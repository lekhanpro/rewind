//! Checks that this machine can run the sandbox.

use crate::{
    fsx::chmod,
    view::{is_opaque, is_whiteout},
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

type Check = Result<String, String>;

/// One line per check: what it is, and either what was found or what to do about it.
pub fn doctor() -> Vec<(String, Check)> {
    // Test on the disk that will hold the layers, when it is already in use.
    let data = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(env::home_dir()?.join(".local/share")))
        .map(|d| d.join("rewind"))
        .filter(|d| d.is_dir())
        .unwrap_or_else(env::temp_dir);
    doctor_in(&data)
}

/// The same, trying the overlay in a temporary folder inside `dir`.
pub fn doctor_in(dir: &Path) -> Vec<(String, Check)> {
    let bwrap = bwrap();
    let ok = bwrap.is_ok();
    let mut out = vec![("bubblewrap".to_string(), bwrap)];
    if ok {
        let namespaces = namespaces();
        let ok = namespaces.is_ok();
        out.push(("user namespaces".into(), namespaces));
        if ok {
            out.push((format!("overlay in {}", dir.display()), overlay(dir)));
        }
    }
    out
}

fn run(command: &mut Command) -> Check {
    let out = command.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().into())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().into())
    }
}

fn bwrap() -> Check {
    let version = run(Command::new("bwrap").arg("--version")).map_err(|e| {
        format!("bwrap cannot be run ({e}). Install the package \"bubblewrap\", 0.11 or newer.")
    })?;
    let help = run(Command::new("bwrap").arg("--help"))?;
    if !help.contains("--tmp-overlay") {
        return Err(format!(
            "{version} has no overlay support. Install bubblewrap 0.11 or newer."
        ));
    }
    Ok(version)
}

fn namespaces() -> Check {
    run(Command::new("bwrap").args([
        "--unshare-user",
        "--disable-userns",
        "--unshare-pid",
        "--unshare-net",
        "--ro-bind",
        "/",
        "/",
        "--proc",
        "/proc",
        "true",
    ]))
    .map(|_| "allowed".into())
    .map_err(|e| {
        format!(
            "{e}. The system blocks unprivileged user namespaces. On Ubuntu 24.04 and newer, add an AppArmor \
             profile for bwrap (package apparmor-profiles, bwrap-userns-restrict) or set \
             kernel.apparmor_restrict_unprivileged_userns=0. On older Debian set \
             kernel.unprivileged_userns_clone=1. In a container, allow nested user namespaces."
        )
    })
}

fn overlay(dir: &Path) -> Check {
    let hint = "Layers need Linux 5.11 or newer (6.6 on tmpfs) and a local disk such as ext4, btrfs or xfs, not \
                NFS or a container's own overlay.";
    let temp =
        tempfile::tempdir_in(dir).map_err(|e| format!("cannot write to {}: {e}", dir.display()))?;
    let at = |s: &str| temp.path().join(s);
    let setup = || -> std::io::Result<()> {
        for d in ["low/d", "up", "work"] {
            fs::create_dir_all(at(d))?;
        }
        fs::write(at("low/f"), "")?;
        fs::write(at("low/d/f"), "")
    };
    setup().map_err(|e| e.to_string())?;
    let result = run(Command::new("bwrap")
        .args(["--unshare-user", "--ro-bind", "/", "/", "--overlay-src"])
        .arg(at("low"))
        .arg("--overlay")
        .args([at("up"), at("work"), at("low")])
        .arg("--chdir")
        .arg(at("low"))
        .args(["sh", "-c", "rm f && rm -r d && mkdir d"]));
    // The kernel leaves a folder here that a plain delete cannot enter.
    let _ = chmod(&at("work/work"), 0o700);
    result.map_err(|e| format!("{e}. {hint}"))?;
    let hole = at("up/f");
    let whiteout = hole
        .symlink_metadata()
        .is_ok_and(|m| is_whiteout(&hole, &m));
    if !whiteout || !is_opaque(&at("up/d")) {
        return Err(format!("deletions are not recorded as expected. {hint}"));
    }
    Ok("works".into())
}
