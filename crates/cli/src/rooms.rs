//! Rewind's file layers as the place where guests live, for `rw_guests`.

use anyhow::Result;
use async_trait::async_trait;
use rw_core::LayerId;
use rw_guests::{Den, Kept, Lodging, Pipes, Stay};
use rw_layers::{Host, Layers, Limits};
use std::{
    any::Any,
    path::{Path, PathBuf},
};

/// The layers as the place where guests live.
pub struct Rooms {
    pub layers: Layers,
    /// For one guest and all it starts.
    pub limits: Limits,
}

struct Room(Host);

#[async_trait]
impl Den for Rooms {
    fn project(&self) -> &Path {
        self.layers.project()
    }

    async fn open(&self, chain: &[LayerId], stay: Stay) -> Result<Box<dyn Lodging>> {
        let stay = rw_layers::Stay {
            command: stay.command,
            env: stay.env,
            own: stay.own,
            aside: stay.aside,
            seen: stay.seen,
            network: true,
            limits: self.limits,
        };
        Ok(Box::new(Room(self.layers.host(chain, stay).await?)))
    }
}

#[async_trait]
impl Lodging for Room {
    fn pipes(&mut self) -> Option<Pipes> {
        Some(Pipes {
            stdin: Box::new(self.0.stdin.take()?),
            stdout: Box::new(self.0.stdout.take()?),
            stderr: Box::new(self.0.stderr.take()?),
        })
    }

    async fn hold(&self) -> Box<dyn Any + Send> {
        Box::new(self.0.hold().await)
    }

    async fn keep(&self, layer: LayerId) -> Result<Option<Kept>> {
        let kept = self.0.keep(layer).await?;
        Ok(kept.map(|(changes, missed)| Kept { changes, missed }))
    }

    fn unread(&self) -> Vec<PathBuf> {
        self.0.unread()
    }

    fn why(&self) -> String {
        self.0.why()
    }

    async fn stop(&self) {
        self.0.stop().await
    }
}
