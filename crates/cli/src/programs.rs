//! Programs that keep running, in the sandbox and the layers of the session.

use anyhow::Result;
use async_trait::async_trait;
use rw_core::{Change, LayerId, Screen, Site};
use rw_engine::{Place, Program, Programs, Terminal};
use rw_layers::{Job, Layers, Net, Term};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::watch;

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

struct Seat(Term);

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

    async fn terminal(
        &self,
        chain: &[LayerId],
        command: &str,
        hosts: &[Site],
    ) -> Result<Arc<dyn Terminal>> {
        let term = self.layers.term(Some(&self.net), chain, command, hosts);
        Ok(Arc::new(Seat(term.await?)))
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

#[async_trait]
impl Terminal for Seat {
    fn screen(&self) -> Screen {
        self.0.screen()
    }
    fn changes(&self) -> watch::Receiver<u64> {
        self.0.changes()
    }
    fn send(&self, keys: &str) -> Result<()> {
        self.0.send(keys)
    }
    fn resize(&self, rows: u16, columns: u16) -> Result<()> {
        self.0.resize(rows, columns)
    }
    fn refused(&self) -> Option<String> {
        self.0.refused()
    }
    fn why(&self) -> String {
        self.0.why()
    }
    async fn ended(&self) {
        self.0.ended().await;
    }
    async fn end(&self) {
        self.0.end().await;
    }
    async fn keep(&self, layer: LayerId) -> Result<Option<(Vec<Change>, Vec<PathBuf>)>> {
        self.0.keep(layer).await
    }
}
