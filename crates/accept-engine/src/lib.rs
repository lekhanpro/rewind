//! Kit for the blind acceptance suite of `rw_engine`: an in-memory `Files`, a scripted `Provider`, a checker that
//! judges every event against the contract in `rw_core`, and a rig that ties them to a running engine.
//!
//! Everything here is written from the contract alone, never from the engine's source.

pub mod checker;
pub mod files;
pub mod model;
pub mod rig;
pub mod shell;

pub use checker::{Checker, check_conversation};
pub use files::{Faults, MemFiles};
pub use model::{Act, Model, Seen};
pub use rig::Rig;

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

pub type FileMap = BTreeMap<String, Vec<u8>>;

/// Broken promises noticed inside the fakes, where a panic would only look like a failing tool.
#[derive(Clone, Default)]
pub struct Violations(Arc<Mutex<Vec<String>>>);

impl Violations {
    pub fn add(&self, text: impl Into<String>) {
        self.0.lock().unwrap().push(text.into());
    }
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// SplitMix64: enough randomness for tests, and a seed reproduces it.
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: impl Hash) -> Self {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        seed.hash(&mut h);
        Self(h.finish())
    }
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    pub fn percent(&mut self, p: u64) -> bool {
        self.below(100) < p
    }
    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len() as u64) as usize]
    }
}
