//! `Files` in memory. Strict about how the engine uses it: every misuse is a violation.

use crate::shell::{self, Stmt};
use crate::{FileMap, Rng, Violations};
use anyhow::{anyhow, bail};
use async_trait::async_trait;
use rw_core::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Open,
    Committed,
    Abandoned,
    /// `begin` was made to fail.
    Unborn,
}

#[derive(Clone)]
struct Layer {
    parents: Vec<LayerId>,
    delta: BTreeMap<String, Option<Vec<u8>>>,
    by_shell: BTreeSet<String>,
    state: State,
    /// Calls that are changing it right now.
    busy: u32,
}

/// Percent chance that each call fails.
#[derive(Clone, Copy, Debug, Default)]
pub struct Faults {
    pub begin: u64,
    pub read: u64,
    pub write: u64,
    pub exec: u64,
    pub commit: u64,
    pub abandon: u64,
}

#[derive(Clone, Default)]
struct Inner {
    /// The project when the session started. Layers sit on this even after an apply.
    base: FileMap,
    /// The project now.
    real: FileMap,
    layers: BTreeMap<LayerId, Layer>,
    backups: BTreeMap<String, FileMap>,
    execs: Vec<(LayerId, Exec)>,
    conflicts: Vec<PathBuf>,
    faults: Option<(Rng, Faults)>,
}

#[derive(Default)]
pub struct MemFiles {
    inner: Mutex<Inner>,
    pub violations: Violations,
}

impl MemFiles {
    pub fn new(base: &[(&str, &str)]) -> Self {
        let base: FileMap = base
            .iter()
            .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
            .collect();
        let me = Self::default();
        *me.inner.lock().unwrap() = Inner {
            real: base.clone(),
            base,
            ..Default::default()
        };
        me
    }
    /// The same files with a future of their own.
    pub fn copy(&self) -> Self {
        Self {
            inner: Mutex::new(self.inner.lock().unwrap().clone()),
            ..Default::default()
        }
    }
    pub fn base(&self) -> FileMap {
        self.inner.lock().unwrap().base.clone()
    }
    pub fn real(&self) -> FileMap {
        self.inner.lock().unwrap().real.clone()
    }
    /// All files as seen from a layer. None when it was never committed.
    pub fn committed_view(&self, layer: LayerId) -> Option<FileMap> {
        let i = self.inner.lock().unwrap();
        (i.layers.get(&layer)?.state == State::Committed).then(|| i.view(layer))
    }
    pub fn execs(&self) -> Vec<Exec> {
        self.inner
            .lock()
            .unwrap()
            .execs
            .iter()
            .map(|e| e.1.clone())
            .collect()
    }
    pub fn set_conflicts(&self, paths: &[&str]) {
        self.inner.lock().unwrap().conflicts = paths.iter().map(PathBuf::from).collect();
    }
    pub fn set_faults(&self, seed: u64, faults: Faults) {
        self.inner.lock().unwrap().faults = Some((Rng::new(("faults", seed)), faults));
    }
    pub fn open_layers(&self) -> Vec<LayerId> {
        let i = self.inner.lock().unwrap();
        i.layers
            .iter()
            .filter(|(_, l)| l.state == State::Open)
            .map(|(id, _)| *id)
            .collect()
    }
    pub fn layer_count(&self) -> usize {
        self.inner.lock().unwrap().layers.len()
    }

    fn fault(&self, of: impl Fn(&Faults) -> u64, what: &str) -> anyhow::Result<()> {
        if let Some((rng, f)) = &mut self.inner.lock().unwrap().faults {
            anyhow::ensure!(!rng.percent(of(f)), "injected {what} failure");
        }
        Ok(())
    }
    fn open<'a>(
        &self,
        i: &'a mut Inner,
        layer: LayerId,
        what: &str,
    ) -> anyhow::Result<&'a mut Layer> {
        match i.layers.get_mut(&layer) {
            Some(l) if l.state == State::Open => Ok(l),
            other => {
                let state = other.map(|l| l.state);
                self.violations.add(format!(
                    "{what} on layer {layer}, which is {state:?}, not open"
                ));
                Err(anyhow!("layer {layer} is not open"))
            }
        }
    }
    fn busy(&self, layer: LayerId, what: &str) -> anyhow::Result<Busy<'_>> {
        self.open(&mut self.inner.lock().unwrap(), layer, what)?
            .busy += 1;
        Ok(Busy(self, layer))
    }
    fn change(
        &self,
        layer: LayerId,
        by_shell: bool,
        make: impl FnOnce(&FileMap) -> Option<(String, Option<Vec<u8>>)>,
    ) -> bool {
        let mut i = self.inner.lock().unwrap();
        let view = i.view(layer);
        let Some((path, data)) = make(&view) else {
            return false;
        };
        let l = i.layers.get_mut(&layer).unwrap();
        if l.state != State::Open {
            self.violations
                .add(format!("layer {layer} changed after it was {:?}", l.state));
            return false;
        }
        if by_shell {
            l.by_shell.insert(path.clone());
        }
        l.delta.insert(path, data);
        true
    }
}

/// Counts down even when the engine drops the future halfway.
struct Busy<'a>(&'a MemFiles, LayerId);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0
            .inner
            .lock()
            .unwrap()
            .layers
            .get_mut(&self.1)
            .unwrap()
            .busy -= 1;
    }
}

impl Inner {
    fn chain_view(&self, chain: &[LayerId]) -> FileMap {
        let mut out = self.base.clone();
        for id in chain {
            for (p, d) in &self.layers[id].delta {
                shell::set(&mut out, (p.clone(), d.clone()));
            }
        }
        out
    }
    fn view(&self, layer: LayerId) -> FileMap {
        let mut chain = self.layers[&layer].parents.clone();
        chain.push(layer);
        self.chain_view(&chain)
    }
    fn changes(old: &FileMap, new: &FileMap, by_shell: &BTreeSet<String>) -> Vec<Change> {
        let lines =
            |d: Option<&Vec<u8>>| d.map_or(0, |d| d.iter().filter(|b| **b == b'\n').count() as u32);
        let paths: BTreeSet<_> = old.keys().chain(new.keys()).collect();
        paths
            .into_iter()
            .filter(|p| old.get(*p) != new.get(*p))
            .map(|p| Change {
                path: p.into(),
                kind: match (old.get(p), new.get(p)) {
                    (None, _) => ChangeKind::Added,
                    (_, None) => ChangeKind::Deleted,
                    _ => ChangeKind::Modified,
                },
                added: lines(new.get(p)),
                removed: lines(old.get(p)),
                by_shell: by_shell.contains(p),
            })
            .collect()
    }
}

fn safe(path: &str) -> anyhow::Result<String> {
    let path = path.trim_start_matches("./");
    if path.is_empty() || path.starts_with('/') || path.split('/').any(|p| p == "..") {
        bail!("{path} is outside the project");
    }
    Ok(path.into())
}

#[async_trait]
impl Files for MemFiles {
    async fn begin(&self, layer: LayerId, parents: &[LayerId]) -> anyhow::Result<()> {
        let fault = self.fault(|f| f.begin, "begin");
        let mut i = self.inner.lock().unwrap();
        if i.layers.contains_key(&layer) {
            self.violations.add(format!("layer id {layer} used twice"));
            bail!("layer {layer} exists");
        }
        for p in parents {
            if i.layers.get(p).map(|l| l.state) != Some(State::Committed) {
                self.violations.add(format!(
                    "layer {layer} begun on {p}, which is not committed"
                ));
                bail!("parent {p} is not committed");
            }
        }
        if let Some((last, before)) = parents.split_last()
            && i.layers[last].parents != before
        {
            self.violations.add(format!(
                "layer {layer} begun on {parents:?}, but {last} sits on {:?}",
                i.layers[last].parents
            ));
        }
        let state = if fault.is_err() {
            State::Unborn
        } else {
            State::Open
        };
        i.layers.insert(
            layer,
            Layer {
                parents: parents.into(),
                delta: BTreeMap::new(),
                by_shell: BTreeSet::new(),
                state,
                busy: 0,
            },
        );
        fault
    }

    async fn exec(
        &self,
        layer: LayerId,
        cmd: Exec,
        out: mpsc::Sender<(Stream, String)>,
        cancel: CancellationToken,
    ) -> anyhow::Result<ExecResult> {
        let _busy = self.busy(layer, "exec")?;
        self.inner.lock().unwrap().execs.push((layer, cmd.clone()));
        self.fault(|f| f.exec, "exec")?;
        let Some(stmts) = shell::parse(&cmd.command) else {
            return Ok(ExecResult {
                code: Some(127),
                output: "sh: not found\n".into(),
                timed_out: false,
            });
        };
        let mut res = ExecResult {
            code: Some(0),
            ..Default::default()
        };
        let read = |p: &str| self.inner.lock().unwrap().view(layer).remove(p);
        for s in stmts {
            // The real one cannot stop between two instructions either, but tests want the race to be wide.
            tokio::task::yield_now().await;
            if cancel.is_cancelled() && s != Stmt::Stuck {
                res.code = None;
                break;
            }
            let mut code = 0;
            let mut said = vec![];
            match &s {
                Stmt::Write(..) | Stmt::Append(..) => {
                    self.change(layer, true, |f| s.effect(f));
                }
                Stmt::Rm(_) => code = !self.change(layer, true, |f| s.effect(f)) as i32,
                Stmt::Echo(t) => said.push(format!("{t}\n")),
                Stmt::Cat(p) => match read(p) {
                    Some(d) => said.push(String::from_utf8_lossy(&d).into_owned()),
                    None => code = 1,
                },
                Stmt::Test(p) => code = read(p).is_none() as i32,
                Stmt::Has(t, p) => {
                    code = !read(p).is_some_and(|d| String::from_utf8_lossy(&d).contains(t)) as i32
                }
                Stmt::Exit(n) => code = *n,
                Stmt::Net => said.push(format!("network={}\n", cmd.network)),
                Stmt::Flood(n) => {
                    said.extend((0..*n).map(|k| format!("line {k} of a long and boring log\n")))
                }
                Stmt::Broken => bail!("the sandbox broke"),
                Stmt::TimeOut => res.timed_out = true,
                Stmt::Sleep(ms) => tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(*ms)) => {}
                    _ = cancel.cancelled() => {}
                },
                Stmt::Hang => cancel.cancelled().await,
                Stmt::Stuck => std::future::pending().await,
            }
            for text in said {
                res.output.push_str(&text);
                tokio::select! {
                    _ = out.send((Stream::Out, text)) => {}
                    _ = cancel.cancelled() => break,
                }
            }
            res.code = (!res.timed_out && !cancel.is_cancelled()).then_some(code);
            if s.ends() || res.code.is_none() {
                break;
            }
        }
        Ok(res)
    }

    async fn read(&self, layer: LayerId, path: &str) -> anyhow::Result<Option<Vec<u8>>> {
        self.fault(|f| f.read, "read")?;
        let path = safe(path)?;
        let i = self.inner.lock().unwrap();
        match i.layers.get(&layer).map(|l| l.state) {
            Some(State::Open | State::Committed) => Ok(i.view(layer).remove(&path)),
            other => {
                self.violations
                    .add(format!("read from layer {layer}, which is {other:?}"));
                bail!("no layer {layer}")
            }
        }
    }

    async fn write(&self, layer: LayerId, path: &str, data: &[u8]) -> anyhow::Result<()> {
        let _busy = self.busy(layer, "write")?;
        self.fault(|f| f.write, "write")?;
        let path = safe(path)?;
        tokio::task::yield_now().await;
        self.change(layer, false, |_| Some((path, Some(data.to_vec()))));
        Ok(())
    }

    async fn commit(&self, layer: LayerId) -> anyhow::Result<Vec<Change>> {
        self.fault(|f| f.commit, "commit")?;
        let mut i = self.inner.lock().unwrap();
        let l = self.open(&mut i, layer, "commit")?;
        if l.busy > 0 {
            self.violations.add(format!(
                "layer {layer} committed while {} calls still change it",
                l.busy
            ));
        }
        l.state = State::Committed;
        let l = &i.layers[&layer];
        Ok(Inner::changes(
            &i.chain_view(&l.parents),
            &i.view(layer),
            &l.by_shell,
        ))
    }

    async fn abandon(&self, layer: LayerId) -> anyhow::Result<()> {
        self.fault(|f| f.abandon, "abandon")?;
        let mut i = self.inner.lock().unwrap();
        let l = self.open(&mut i, layer, "abandon")?;
        l.state = State::Abandoned;
        Ok(())
    }

    async fn diff(&self, layer: LayerId, whole: bool) -> anyhow::Result<String> {
        match self.committed_view(layer) {
            Some(_) => Ok(diff_text(layer, whole)),
            None => {
                self.violations
                    .add(format!("diff of layer {layer}, which is not committed"));
                bail!("no layer {layer}")
            }
        }
    }

    async fn plan_apply(&self, layer: LayerId) -> anyhow::Result<ApplyPlan> {
        let Some(view) = self.committed_view(layer) else {
            self.violations.add(format!(
                "plan_apply of layer {layer}, which is not committed"
            ));
            bail!("no layer {layer}")
        };
        let i = self.inner.lock().unwrap();
        Ok(ApplyPlan {
            changes: Inner::changes(&i.real, &view, &BTreeSet::new()),
            conflicts: i.conflicts.clone(),
            skipped: vec![],
        })
    }

    async fn apply(&self, layer: LayerId) -> anyhow::Result<String> {
        let plan = self.plan_apply(layer).await?;
        if !plan.conflicts.is_empty() {
            bail!("conflicts: {:?}", plan.conflicts);
        }
        let mut i = self.inner.lock().unwrap();
        let id = format!("backup-{}", i.backups.len());
        let view = i.view(layer);
        let old = std::mem::replace(&mut i.real, view);
        i.backups.insert(id.clone(), old);
        Ok(id)
    }

    async fn unapply(&self, id: &str) -> anyhow::Result<()> {
        let mut i = self.inner.lock().unwrap();
        i.real = i
            .backups
            .remove(id)
            .ok_or_else(|| anyhow!("no backup {id}"))?;
        Ok(())
    }
}

/// What `MemFiles::diff` answers.
pub fn diff_text(layer: LayerId, whole: bool) -> String {
    format!("diff of layer {layer}, whole {whole}\n")
}
