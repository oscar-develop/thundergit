//! The working tree and the index: `git status --porcelain=v2`, the format git keeps stable for
//! programs. It honours the user's fsmonitor, untracked cache and sparse checkouts.

use std::collections::HashMap;
use std::path::Path;
use std::time::SystemTime;

use crate::cli::{Call, Git};
use crate::error::GitError;
use crate::model::ChangeKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusEntry {
    pub path: String,
    /// Where a renamed file came from.
    pub old_path: Option<String>,
    /// Change already in the index.
    pub staged: Option<ChangeKind>,
    /// Change only in the working tree.
    pub unstaged: Option<ChangeKind>,
    /// Two-letter code of a conflict (`UU`, `AA`, `DU`…).
    pub conflict: Option<String>,
    pub submodule: bool,
}

impl StatusEntry {
    pub fn is_conflict(&self) -> bool {
        self.conflict.is_some()
    }

    pub fn is_untracked(&self) -> bool {
        self.unstaged == Some(ChangeKind::Untracked)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub entries: Vec<StatusEntry>,
    /// `None` when detached.
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub stashes: u32,
    /// What the index has of the files changed in the working tree, for `settle`.
    indexed: Vec<Indexed>,
}

/// A file of the index: its mode and the id of its content.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Indexed {
    path: String,
    mode: String,
    id: String,
}

/// The files already found to be really changed, with their size, date and id in the index: they
/// aren't compared again until something of that is different.
#[derive(Debug, Default)]
pub struct Compared(HashMap<String, (u64, SystemTime, String)>);

/// Bigger files are not compared: reading them on each change would be noticed.
const MAX_COMPARED: u64 = 8 * 1024 * 1024;

impl Status {
    pub fn staged(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.staged.is_some() && !e.is_conflict())
    }

    pub fn unstaged(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries
            .iter()
            .filter(|e| e.unstaged.is_some() || e.is_conflict())
    }

    pub fn conflicts(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries.iter().filter(|e| e.is_conflict())
    }
}

pub async fn read(git: &Git, dir: &Path) -> Result<Status, GitError> {
    let output = git
        .ok(
            dir,
            Call::read([
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--show-stash",
                "--untracked-files=all",
                "--ignore-submodules=dirty",
            ]),
        )
        .await?;
    Ok(parse(&output.stdout))
}

const JUST_WRITTEN: std::time::Duration = std::time::Duration::from_secs(1);

/// Git gives a file as changed when its size is not the one it had, without looking further. If
/// it went back to what it was but with other line endings (`core.autocrlf`), there is no change
/// to show or commit, and yet git refuses to switch branches because of it.
///
/// Looks for those files and writes their entry in the index again with the same content, so that
/// git compares them for real. The file isn't touched and nothing is staged. Returns whether
/// there was any: then the status has to be read again.
pub async fn settle(
    git: &Git,
    dir: &Path,
    status: &Status,
    compared: &mut Compared,
) -> Result<bool, GitError> {
    let mut seen = HashMap::new();
    let mut asked = Vec::new();
    for file in &status.indexed {
        let Ok(meta) = tokio::fs::symlink_metadata(dir.join(&file.path)).await else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_COMPARED {
            continue;
        }
        let now = (meta.len(), modified, file.id.clone());
        if compared.0.get(&file.path) != Some(&now) {
            asked.push(file);
        }
        // Just written, it could change again with the same size and date: on WSL the clock of the
        // files moves every 10 ms. It is looked at again the next time.
        if modified.elapsed().is_ok_and(|age| age < JUST_WRITTEN) {
            continue;
        }
        seen.insert(file.path.clone(), now);
    }
    if asked.is_empty() {
        compared.0 = seen;
        return Ok(false);
    }
    let mut paths = String::new();
    for file in &asked {
        paths.push_str(&file.path);
        paths.push('\n');
    }
    // With the path, git applies the same conversions as when staging.
    let output = git
        .ok(
            dir,
            Call::read(["hash-object", "--stdin-paths"]).stdin(paths),
        )
        .await?;
    compared.0 = seen;
    let ids = output.stdout_text();
    let mut entries = String::new();
    for (file, id) in asked.iter().zip(ids.lines()) {
        if file.id == id {
            entries.push_str(&format!("{} {}\t{}\0", file.mode, file.id, file.path));
        }
    }
    if entries.is_empty() {
        return Ok(false);
    }
    git.ok(
        dir,
        Call::new(["update-index", "-z", "--index-info"]).stdin(entries),
    )
    .await?;
    // Leaves the new size and date written. It ends with an error if other files have changes.
    git.run(dir, Call::new(["update-index", "-q", "--refresh"]))
        .await?;
    Ok(true)
}

fn kind(c: u8) -> Option<ChangeKind> {
    match c {
        b'.' => None,
        other => ChangeKind::from_letter(other as char),
    }
}

pub fn parse(bytes: &[u8]) -> Status {
    let mut status = Status::default();
    let text = String::from_utf8_lossy(bytes);
    let mut fields = text.split('\0');
    while let Some(record) = fields.next() {
        if record.is_empty() {
            continue;
        }
        if let Some(header) = record.strip_prefix("# ") {
            let (key, value) = header.split_once(' ').unwrap_or((header, ""));
            match key {
                "branch.head" if value != "(detached)" => status.branch = Some(value.to_owned()),
                "branch.upstream" => status.upstream = Some(value.to_owned()),
                "branch.ab" => {
                    for part in value.split(' ') {
                        if let Some(n) = part.strip_prefix('+') {
                            status.ahead = n.parse().unwrap_or(0);
                        } else if let Some(n) = part.strip_prefix('-') {
                            status.behind = n.parse().unwrap_or(0);
                        }
                    }
                }
                "stash" => status.stashes = value.parse().unwrap_or(0),
                _ => {}
            }
            continue;
        }
        let kind_char = record.as_bytes()[0];
        match kind_char {
            b'1' | b'2' => {
                // 1 XY sub mH mI mW hH hI path  /  2 XY sub mH mI mW hH hI Xscore path
                let parts = if kind_char == b'1' { 9 } else { 10 };
                let mut split = record.splitn(parts, ' ');
                let _ = split.next();
                let xy = split.next().unwrap_or("..").as_bytes();
                let sub = split.next().unwrap_or("N...");
                let _ = split.next();
                let (mode, on_disk) = (split.next(), split.next());
                let _ = split.next();
                let id = split.next();
                let path = split.last().unwrap_or_default().to_owned();
                if let (Some(mode), Some(id)) = (mode, id)
                    && xy.get(1) == Some(&b'M')
                    && Some(mode) == on_disk
                    && mode.starts_with("100")
                    // They are asked one per line, and git reads quotes as an escaped path.
                    && !path.contains('\n')
                    && !path.starts_with('"')
                {
                    status.indexed.push(Indexed {
                        path: path.clone(),
                        mode: mode.to_owned(),
                        id: id.to_owned(),
                    });
                }
                let old_path = if kind_char == b'2' {
                    fields.next().map(str::to_owned)
                } else {
                    None
                };
                status.entries.push(StatusEntry {
                    path,
                    old_path,
                    staged: xy.first().copied().and_then(kind),
                    unstaged: xy.get(1).copied().and_then(kind),
                    conflict: None,
                    submodule: sub.starts_with('S'),
                });
            }
            b'u' => {
                // u XY sub m1 m2 m3 mW h1 h2 h3 path
                let mut split = record.splitn(11, ' ');
                let _ = split.next();
                let xy = split.next().unwrap_or("UU").to_owned();
                let sub = split.next().unwrap_or("N...");
                let path = split.last().unwrap_or_default().to_owned();
                status.entries.push(StatusEntry {
                    path,
                    old_path: None,
                    staged: None,
                    unstaged: Some(ChangeKind::Conflicted),
                    conflict: Some(xy),
                    submodule: sub.starts_with('S'),
                });
            }
            // A repository inside the working tree (its own `.git`, not a submodule) comes as its
            // folder with a trailing slash: git doesn't look inside it, and there is no file to
            // show or stage. SourceTree leaves it out too.
            b'?' if record.ends_with('/') => {}
            b'?' => status.entries.push(StatusEntry {
                path: record[2..].to_owned(),
                old_path: None,
                staged: None,
                unstaged: Some(ChangeKind::Untracked),
                conflict: None,
                submodule: false,
            }),
            _ => {}
        }
    }
    status.entries.sort_by_cached_key(|e| e.path.to_lowercase());
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_line() {
        let raw = [
            "# branch.oid 1234",
            "# branch.head main",
            "# branch.upstream origin/main",
            "# branch.ab +2 -3",
            "# stash 4",
            "1 M. N... 100644 100644 100644 aaa bbb src/a file.rs",
            "1 .D N... 100644 100644 000000 aaa aaa gone.txt",
            "2 R. N... 100644 100644 100644 aaa aaa R100 new name.txt",
            "old name.txt",
            "u UU N... 100644 100644 100644 100644 a b c both.txt",
            "? fresh.txt",
            "? nested-repo/",
            "1 .M S.M. 160000 160000 160000 aaa aaa sub",
            "",
        ]
        .join("\0");
        let s = parse(raw.as_bytes());
        assert_eq!(s.branch.as_deref(), Some("main"));
        assert_eq!(s.upstream.as_deref(), Some("origin/main"));
        assert_eq!((s.ahead, s.behind, s.stashes), (2, 3, 4));
        let find = |p: &str| s.entries.iter().find(|e| e.path == p).unwrap();
        assert_eq!(find("src/a file.rs").staged, Some(ChangeKind::Modified));
        assert_eq!(find("gone.txt").unstaged, Some(ChangeKind::Deleted));
        let renamed = find("new name.txt");
        assert_eq!(renamed.old_path.as_deref(), Some("old name.txt"));
        assert_eq!(renamed.staged, Some(ChangeKind::Renamed));
        assert!(find("both.txt").is_conflict());
        assert!(find("fresh.txt").is_untracked());
        assert!(find("sub").submodule);
        // A repository inside the working tree is not a change of this one.
        assert!(s.entries.iter().all(|e| !e.path.starts_with("nested-repo")));
        assert_eq!(s.staged().count(), 2);
        assert_eq!(s.unstaged().count(), 4);
    }
}
