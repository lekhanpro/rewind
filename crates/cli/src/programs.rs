//! Programs that keep running, in the sandbox and the layers of the session.

use anyhow::Result;
use async_trait::async_trait;
use rw_core::LayerId;
use rw_engine::{Place, Program, Programs};
use rw_layers::{Job, Layers, Net};
use std::sync::Arc;

pub struct Kept {
    pub layers: Layers,
    /// Shows an address to the user.
    pub browser: fn(&str) -> Result<()>,
}

struct Room {
    layers: Layers,
    net: Arc<Net>,
}

struct Running(Job);

#[async_trait]
impl Programs for Kept {
    async fn place(&self) -> Result<Arc<dyn Place>> {
        let (layers, net) = (self.layers.clone(), Net::new().await?);
        Ok(Arc::new(Room { layers, net }))
    }

    fn browse(&self, address: &str) -> Result<()> {
        (self.browser)(address)
    }
}

#[async_trait]
impl Place for Room {
    fn share(&self, layer: LayerId) {
        self.layers.share(layer, &self.net);
    }

    async fn start(
        &self,
        at: Option<LayerId>,
        now: Option<LayerId>,
        command: &str,
    ) -> Result<Option<Arc<dyn Program>>> {
        let job = self.layers.job(&self.net, at, now, command).await?;
        Ok(job.map(|j| Arc::new(Running(j)) as _))
    }

    async fn open(&self, port: u16) -> Result<(u16, Box<dyn Send + Sync>)> {
        let open = self.net.open(port).await?;
        Ok((open.port, Box::new(open)))
    }
}

#[async_trait]
impl Program for Running {
    async fn show(&self, layer: Option<LayerId>) -> Result<bool> {
        self.0.go(layer).await
    }
    fn output(&self, from: u64) -> (String, u64) {
        self.0.output(from)
    }
    async fn ports(&self) -> Vec<u16> {
        self.0.ports().await
    }
    fn has_ended(&self) -> bool {
        self.0.has_ended()
    }
    fn why(&self) -> String {
        self.0.why()
    }
    async fn ended(&self) {
        self.0.ended().await;
    }
    async fn stop(&self) {
        self.0.stop().await;
    }
}
