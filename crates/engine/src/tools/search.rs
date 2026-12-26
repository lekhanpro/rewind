//! Looking around. These go through the shell so that they see the same files as commands do, and use ripgrep
//! when it is there because it knows about ignored files.

use super::{Cx, Glob, Grep, Ls};
use crate::text::head;
use anyhow::bail;
use rw_core::ExecResult;

const TIMEOUT: u64 = 30;
const MAX_ENTRIES: usize = 500;
const MAX_MATCHES: usize = 200;
const HAS_RG: &str = "command -v rg >/dev/null 2>&1";

pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Starts with `./` so that a name like `-rf` can never be taken for a flag.
pub fn quote_path(path: &str) -> String {
    match path {
        "." => ".".into(),
        p => quote(&format!("./{p}")),
    }
}

pub async fn ls(cx: &Cx<'_>, a: Ls) -> anyhow::Result<String> {
    let path = a.path.as_deref().unwrap_or(".");
    let r = run(cx, format!("ls -1Ap {}", quote_path(path))).await?;
    if r.code != Some(0) {
        bail!("{}", r.output.trim());
    }
    Ok(list(
        r.output.lines().map(String::from),
        MAX_ENTRIES,
        "(empty folder)",
    ))
}

pub async fn grep(cx: &Cx<'_>, a: Grep) -> anyhow::Result<String> {
    let path = quote_path(a.path.as_deref().unwrap_or("."));
    let case = if a.ignore_case { " -i" } else { "" };
    let pattern = quote(&a.pattern);
    let (mut rg_glob, mut grep_glob) = (String::new(), String::new());
    if let Some(glob) = a.glob.filter(|g| !g.is_empty()) {
        rg_glob = format!(" -g {}", quote(&glob));
        // Plain grep can only filter by file name.
        let name = glob.rsplit('/').next().unwrap_or("*");
        grep_glob = format!(" --include={}", quote(name));
    }
    let r = run(
        cx,
        format!(
            "if {HAS_RG}; then rg --no-config -nH --no-heading --color=never --hidden{case}{rg_glob} -g '!.git' \
             -e {pattern} -- {path}; else grep -rnHIE --exclude-dir=.git{case}{grep_glob} -e {pattern} -- {path}; fi"
        ),
    )
    .await?;
    match r.code {
        Some(0) => Ok(list(
            r.output
                .lines()
                .map(|l| l.strip_prefix("./").unwrap_or(l))
                .map(|l| match head(l, 400) {
                    all if all.len() == l.len() => all.to_string(),
                    part => format!("{part} [line cut]"),
                }),
            MAX_MATCHES,
            "No matches.",
        )),
        Some(1) => Ok("No matches.".into()),
        _ => bail!("{}", crate::text::cut_middle(r.output.trim().into(), 4000)),
    }
}

pub async fn glob(cx: &Cx<'_>, a: Glob) -> anyhow::Result<String> {
    let path = a.path.as_deref().unwrap_or(".");
    let pattern = a.pattern.trim_start_matches("./");
    // In find, `*` also matches slashes, so `**/` is close enough to `*`.
    let test = if pattern.contains('/') {
        format!(
            "-path {}",
            quote(&format!("./{}", pattern.replace("**/", "*")))
        )
    } else {
        format!("-name {}", quote(pattern))
    };
    // Patterns are relative to `path`, and ripgrep takes them relative to where it runs.
    let r = run(
        cx,
        format!(
            "cd {} && if {HAS_RG}; then rg --no-config --files --hidden -g {} -g '!.git'; \
             else find . -name .git -prune -o -type f {test} -print; fi",
            quote_path(path),
            quote(pattern),
        ),
    )
    .await?;
    if r.code != Some(0) && !r.output.trim().is_empty() {
        bail!("{}", crate::text::cut_middle(r.output.trim().into(), 4000));
    }
    let mut found: Vec<String> = r
        .output
        .lines()
        .map(|l| l.strip_prefix("./").unwrap_or(l))
        .map(|l| match path {
            "." => l.to_string(),
            dir => format!("{dir}/{l}"),
        })
        .collect();
    found.sort();
    Ok(list(found.into_iter(), MAX_ENTRIES, "No files match."))
}

async fn run(cx: &Cx<'_>, command: String) -> anyhow::Result<ExecResult> {
    let r = cx.exec(command, TIMEOUT, false, |_| {}).await;
    if cx.cancel.is_cancelled() && !matches!(&r, Ok(r) if r.code.is_some()) {
        bail!("[{}]", super::CANCELLED);
    }
    let r = r?;
    if r.timed_out {
        bail!("Took longer than {TIMEOUT} seconds. Narrow it down with `path`.");
    }
    Ok(r)
}

fn list(lines: impl Iterator<Item = String>, max: usize, none: &str) -> String {
    let lines: Vec<String> = lines.collect();
    if lines.is_empty() {
        return none.into();
    }
    let mut out = lines[..lines.len().min(max)].join("\n");
    if lines.len() > max {
        out.push_str(&format!(
            "\n[{} more left out. Be more specific.]",
            lines.len() - max
        ));
    }
    out
}
