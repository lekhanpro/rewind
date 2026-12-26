//! Long outputs of commands: the model gets the start and the end, and the whole lies in a file that it can read.

use crate::run::Run;
use crate::text::{cut_middle, head, tail, thousands};
use crate::tools::{self, Cx, Read};
use anyhow::{bail, ensure};
use rw_core::*;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// Where they lie for commands and for the model.
const PLACE: &str = "/tmp/rewind/";
/// Of the start and of the end of one output. A file this large can still be opened.
const HALF: usize = 2_000_000;
const PATIENCE: Duration = Duration::from_secs(5);

/// All that a command says, as far as it is not endless.
#[derive(Default)]
pub struct Whole {
    head: String,
    tail: String,
    /// All bytes that came.
    pub size: usize,
}

impl Whole {
    pub fn push(&mut self, text: &str) {
        self.size += text.len();
        if self.tail.is_empty() && self.head.len() + text.len() <= HALF {
            return self.head.push_str(text);
        }
        self.tail.push_str(text);
        if self.tail.len() > 2 * HALF {
            self.tail = tail(&self.tail, HALF).to_string();
        }
    }

    pub fn finish(self) -> String {
        let end = tail(&self.tail, HALF);
        match self.size - self.head.len() - end.len() {
            0 => self.head + end,
            gone => format!(
                "{}\n[... {} bytes were too much to keep and are gone ...]\n{end}",
                self.head,
                thousands(gone)
            ),
        }
    }
}

/// The output for the model, at most about `max` bytes of it. When that is not all, the rest is kept in a file.
pub async fn shorten(cx: &Cx<'_>, output: String, whole: Whole, max: usize) -> String {
    // The sandbox leaves out the middle by itself when it is huge.
    if output.len().max(whole.size) <= max {
        return output;
    }
    let size = whole.size.max(output.len());
    let all = match whole.size >= output.len() {
        true => whole.finish(),
        // Not everything was passed on while it ran.
        false => output.clone(),
    };
    static NUMBER: AtomicU32 = AtomicU32::new(1);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let name = format!("output-{}-{number}.txt", cx.layer);
    // A command that was stopped may still hold the layer.
    let keep = cx.files.keep(cx.layer, &name, all.as_bytes());
    let Ok(Ok(Some(path))) = tokio::time::timeout(PATIENCE, keep).await else {
        // Without a file it is cut as ever.
        return cut_middle(output, max);
    };
    if output.len() <= max {
        return format!("{}\n[The whole output is in {path}.]", output.trim_end());
    }
    let (a, b) = (head(&output, max / 2), tail(&output, max / 2));
    let gone = size.saturating_sub(a.len() + b.len());
    format!(
        "{a}\n[... {} bytes cut here. The whole output is in {path}: `read` shows it in parts, and grep in `bash` \
         searches it ...]\n{b}",
        thousands(gone)
    )
}

/// The file with the whole of this output.
pub fn path_in(output: &str) -> Option<&str> {
    let from = output.find(&format!("{PLACE}output-"))?;
    let end = output[from..].find(".txt")? + from + 4;
    let path = &output[from..end];
    (!path.contains(char::is_whitespace)).then_some(path)
}

/// `cut_middle` for an output that may name such a file, which must not get lost.
pub fn cut(output: String, max: usize) -> String {
    let path = path_in(&output).map(String::from);
    let out = cut_middle(output, max);
    match path {
        Some(path) if !out.contains(&path) => format!("{out}\n[The whole output is in {path}.]"),
        _ => out,
    }
}

impl Run {
    /// Reading such a file. None for any other path.
    pub async fn read_kept(
        &self,
        layer: LayerId,
        call: &ToolCall,
        truncated: bool,
    ) -> anyhow::Result<Option<String>> {
        let Ok(asked) = serde_json::from_value::<Read>(tools::args(call, truncated)?) else {
            return Ok(None);
        };
        let project = &self.engine.opts.project;
        if !asked.path.starts_with(PLACE)
            || tools::within(Path::new(&asked.path), project).is_some()
        {
            return Ok(None);
        }
        let path = &asked.path;
        let Some(data) = self.engine.files.kept(layer, path).await? else {
            bail!(
                "{path} is not here. It belongs to a step that is not on the way to this one, or it was removed to make \
                 room. Run the command again if you need its output."
            );
        };
        ensure!(
            data.len() <= tools::MAX_READ_FILE,
            "{path} is too large to open. Use grep, head or tail in `bash` to see parts of it."
        );
        let text = String::from_utf8_lossy(&data);
        tools::read(&text, &asked, self.engine.opts.limits.read_bytes()).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_has_a_limit_and_says_so() {
        let mut whole = Whole::default();
        whole.push("first é");
        whole.push(" second");
        assert_eq!(whole.finish(), "first é second");
        let mut whole = Whole::default();
        let line = "é".repeat(500);
        for _ in 0..9_000 {
            whole.push(&line);
        }
        whole.push("LAST");
        assert_eq!(whole.size, 9_000_004);
        let all = whole.finish();
        assert!(all.len() <= tools::MAX_READ_FILE, "{}", all.len());
        assert!(all.starts_with('é') && all.ends_with("éLAST"));
        assert!(
            all.contains("5,000,004 bytes were too much to keep")
                || all.contains("bytes were too much to keep")
        );
    }

    #[test]
    fn the_name_of_the_file_outlives_every_cut() {
        let text = format!(
            "{}\n[... 9 bytes cut here. The whole output is in /tmp/rewind/output-3-1.txt: `read` ...]\n{}",
            "a".repeat(5000),
            "b".repeat(5000)
        );
        assert_eq!(path_in(&text), Some("/tmp/rewind/output-3-1.txt"));
        assert!(cut(text.clone(), 20_000) == text);
        assert!(
            cut(text, 1000).ends_with("b\n[The whole output is in /tmp/rewind/output-3-1.txt.]")
        );
        assert_eq!(path_in("ls /tmp/rewind/output-"), None);
        assert_eq!(cut("x".repeat(50), 1000), "x".repeat(50));
    }
}
