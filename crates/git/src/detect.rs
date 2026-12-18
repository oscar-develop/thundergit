//! Finding the `git` executable and the optional extensions (LFS, git-flow).

use std::path::{Path, PathBuf};

use crate::cli::{Call, Git};

pub const DOWNLOAD_URL: &str = "https://git-scm.com/downloads";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tools {
    /// `git version 2.48.1.windows.1` → `2.48.1.windows.1`.
    pub version: String,
    pub lfs: bool,
    pub flow: bool,
    /// The user's name and email for commits, as git sees them here.
    pub user_name: String,
    pub user_email: String,
}

/// The executable to use: the one configured, or `git` from the `PATH`, or the usual install
/// folders on Windows.
pub fn locate(configured: &str) -> PathBuf {
    let configured = configured.trim();
    if !configured.is_empty() {
        return PathBuf::from(configured);
    }
    if let Some(found) = in_path("git") {
        return found;
    }
    if cfg!(windows) {
        let mut candidates = Vec::new();
        for var in [
            "ProgramFiles",
            "ProgramW6432",
            "ProgramFiles(x86)",
            "LOCALAPPDATA",
        ] {
            if let Some(base) = std::env::var_os(var) {
                let base = PathBuf::from(base);
                candidates.push(base.join("Git").join("cmd").join("git.exe"));
                candidates.push(
                    base.join("Programs")
                        .join("Git")
                        .join("cmd")
                        .join("git.exe"),
                );
            }
        }
        if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
            return found;
        }
    }
    PathBuf::from("git")
}

fn in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_owned()]
    };
    std::env::split_paths(&path)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| p.is_file())
}

/// Asks git its version and which extensions are there. `None` if git can't be run.
pub async fn tools(git: &Git, dir: &Path) -> Option<Tools> {
    let output = git.run(dir, Call::read(["--version"])).await.ok()?;
    if !output.success() {
        return None;
    }
    let version = output
        .stdout_text()
        .trim()
        .trim_start_matches("git version")
        .trim()
        .to_owned();
    let lfs = git
        .run(dir, Call::read(["lfs", "version"]))
        .await
        .is_ok_and(|o| o.success());
    let flow = git
        .run(dir, Call::read(["flow", "version"]))
        .await
        .is_ok_and(|o| o.success());
    let config = |key: &'static str| async move {
        git.run(dir, Call::read(["config", "--global", key]))
            .await
            .map(|o| o.stdout_text().trim().to_owned())
            .unwrap_or_default()
    };
    Some(Tools {
        version,
        lfs,
        flow,
        user_name: config("user.name").await,
        user_email: config("user.email").await,
    })
}
