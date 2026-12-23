//! Reading a repository with gix: where HEAD is, branches, tags, remotes and commits.
//!
//! A few things gix has no ready answer for (ahead/behind of every branch, the stash list,
//! submodule state and the files a commit changed) come from one `git` call each.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::cli::{Call, Git};
use crate::error::GitError;
use crate::model::{
    Branch, ChangeKind, CommitDetails, FileChange, Head, InProgress, Oid, RefKind, RefLabel, Refs,
    Remote, RemoteBranch, RepoInfo, Signature, Stash, Submodule, Tag,
};
use crate::status::Status;

/// Opens the repository that contains `path`.
pub fn open(path: &Path) -> Result<gix::ThreadSafeRepository, GitError> {
    let repo =
        gix::discover(path).map_err(|e| GitError::read(format!("{}: {e}", path.display())))?;
    Ok(repo.into_sync())
}

/// Whether `path` is (inside) a repository.
pub fn is_repo(path: &Path) -> bool {
    gix::discover(path).is_ok()
}

/// The top folder of the working tree that contains `path`.
pub fn workdir_of(path: &Path) -> Option<PathBuf> {
    let repo = gix::discover(path).ok()?;
    repo.workdir().map(Path::to_owned)
}

pub fn head(repo: &gix::Repository) -> Head {
    let branch = repo
        .head_name()
        .ok()
        .flatten()
        .map(|name| name.shorten().to_string());
    let id = repo.head_id().ok().map(gix::Id::detach);
    let unborn = id.is_none();
    let detached = repo.head().map(|h| h.is_detached()).unwrap_or(false);
    Head {
        branch: if detached { None } else { branch },
        id,
        unborn,
    }
}

/// The operation in progress, with the step of a rebase.
pub fn in_progress(repo: &gix::Repository) -> InProgress {
    use gix::state::InProgress as S;
    let git_dir = repo.git_dir();
    let read_number = |path: PathBuf| -> u32 {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    };
    match repo.state() {
        None => InProgress::None,
        Some(S::Merge) => InProgress::Merge,
        Some(S::CherryPick | S::CherryPickSequence) => InProgress::CherryPick,
        Some(S::Revert | S::RevertSequence) => InProgress::Revert,
        Some(S::Bisect) => InProgress::Bisect,
        Some(S::ApplyMailbox) => InProgress::Apply,
        Some(S::Rebase | S::RebaseInteractive | S::ApplyMailboxRebase) => {
            let merge = git_dir.join("rebase-merge");
            let apply = git_dir.join("rebase-apply");
            let (step, total) = if merge.is_dir() {
                (
                    read_number(merge.join("msgnum")),
                    read_number(merge.join("end")),
                )
            } else {
                (
                    read_number(apply.join("next")),
                    read_number(apply.join("last")),
                )
            };
            InProgress::Rebase {
                interactive: merge.join("interactive").exists(),
                step,
                total,
            }
        }
    }
}

pub fn info(repo: &gix::Repository, status: &Status) -> RepoInfo {
    let git_dir = repo.git_dir().to_owned();
    let config = repo.config_snapshot();
    let value = |key: &str| {
        config
            .string(key)
            .map(|v| v.to_string())
            .unwrap_or_default()
    };
    RepoInfo {
        user_name: value("user.name"),
        user_email: value("user.email"),
        workdir: repo
            .workdir()
            .map_or_else(|| git_dir.clone(), Path::to_owned),
        index_locked: git_dir.join("index.lock").exists(),
        shallow: repo.is_shallow().unwrap_or(false),
        git_dir,
        head: head(repo),
        state: in_progress(repo),
        upstream: status.upstream.clone(),
        ahead: status.ahead,
        behind: status.behind,
        stashes: status.stashes,
    }
}

/// Branches, remote branches, tags and remotes, without the tracking information.
pub fn refs(repo: &gix::Repository) -> Result<Refs, GitError> {
    let mut out = Refs::default();
    let head = repo
        .head_name()
        .ok()
        .flatten()
        .map(|n| n.shorten().to_string());
    let platform = repo.references().map_err(GitError::read)?;
    for mut r in platform.local_branches().map_err(GitError::read)?.flatten() {
        let name = r.name().shorten().to_string();
        let Ok(id) = r.peel_to_id() else { continue };
        out.branches.push(Branch {
            is_head: head.as_deref() == Some(name.as_str()),
            name,
            target: id.detach(),
            upstream: None,
            ahead: 0,
            behind: 0,
            gone: false,
        });
    }
    for mut r in platform
        .remote_branches()
        .map_err(GitError::read)?
        .flatten()
    {
        let short = r.name().shorten().to_string();
        let Some((remote, name)) = short.split_once('/') else {
            continue;
        };
        // `origin/HEAD` only says which branch is the remote's default.
        if name == "HEAD" {
            continue;
        }
        let (remote, name) = (remote.to_owned(), name.to_owned());
        let Ok(id) = r.peel_to_id() else { continue };
        out.remote_branches.push(RemoteBranch {
            remote,
            name,
            target: id.detach(),
        });
    }
    for mut r in platform.tags().map_err(GitError::read)?.flatten() {
        let name = r.name().shorten().to_string();
        let direct = r.target().try_id().map(ToOwned::to_owned);
        let Ok(id) = r.peel_to_id() else { continue };
        let annotated = direct.is_some_and(|d| d != id.detach());
        out.tags.push(Tag {
            name,
            target: id.detach(),
            annotated,
        });
    }
    let config = repo.config_snapshot();
    for name in repo.remote_names() {
        let name = name.to_string();
        let fetch_url = config
            .string(format!("remote.{name}.url").as_str())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let push_url = config
            .string(format!("remote.{name}.pushurl").as_str())
            .map_or_else(|| fetch_url.clone(), |s| s.to_string());
        out.remotes.push(Remote {
            name,
            fetch_url,
            push_url,
        });
    }
    sort_naturally(&mut out.branches, |b| &b.name);
    sort_naturally(&mut out.remote_branches, |b| &b.name);
    out.remote_branches.sort_by(|a, b| a.remote.cmp(&b.remote));
    sort_naturally(&mut out.tags, |t| &t.name);
    out.tags.reverse();
    Ok(out)
}

fn sort_naturally<T>(items: &mut [T], key: impl Fn(&T) -> &str) {
    items.sort_by(|a, b| natural_cmp(key(a), key(b)));
}

/// Compares names with their numbers as numbers: `v2` before `v10`.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut n = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        n.push(c);
                        it.next();
                    }
                    n
                };
                let (na, nb) = (take(&mut a), take(&mut b));
                let order = na
                    .trim_start_matches('0')
                    .len()
                    .cmp(&nb.trim_start_matches('0').len())
                    .then_with(|| na.trim_start_matches('0').cmp(nb.trim_start_matches('0')));
                if order.is_ne() {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order.is_ne() {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

/// Upstream, ahead and behind of every local branch, in a single call.
pub async fn tracking(git: &Git, dir: &Path, refs: &mut Refs) -> Result<(), GitError> {
    let output = git
        .ok(
            dir,
            Call::read([
                "for-each-ref",
                "--format=%(refname:short)%1f%(upstream:short)%1f%(upstream:track,nobracket)",
                "refs/heads",
            ]),
        )
        .await?;
    let text = output.stdout_text();
    let mut by_name = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split('\x1f');
        let (Some(name), Some(upstream), track) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        by_name.insert(name.to_owned(), (upstream.to_owned(), track.unwrap_or("")));
    }
    for branch in &mut refs.branches {
        let Some((upstream, track)) = by_name.get(&branch.name) else {
            continue;
        };
        if upstream.is_empty() {
            continue;
        }
        branch.upstream = Some(upstream.clone());
        branch.gone = *track == "gone";
        for part in track.split(", ") {
            if let Some(n) = part.strip_prefix("ahead ") {
                branch.ahead = n.parse().unwrap_or(0);
            } else if let Some(n) = part.strip_prefix("behind ") {
                branch.behind = n.parse().unwrap_or(0);
            }
        }
    }
    Ok(())
}

pub async fn stashes(git: &Git, dir: &Path) -> Result<Vec<Stash>, GitError> {
    let output = git
        .ok(
            dir,
            Call::read(["stash", "list", "--format=%H%x1f%ct%x1f%gs"]),
        )
        .await?;
    Ok(output
        .stdout_text()
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let (id, rest) = line.split_once('\x1f')?;
            let (time, message) = rest.split_once('\x1f')?;
            Some(Stash {
                index,
                id: Oid::from_hex(id.as_bytes()).ok()?,
                message: message.to_owned(),
                time: time.parse().unwrap_or_default(),
            })
        })
        .collect())
}

pub async fn submodules(git: &Git, dir: &Path) -> Result<Vec<Submodule>, GitError> {
    if !dir.join(".gitmodules").is_file() {
        return Ok(Vec::new());
    }
    let config = git
        .run(
            dir,
            Call::read([
                "config",
                "-f",
                ".gitmodules",
                "--get-regexp",
                r"^submodule\..*\.(path|url)$",
            ]),
        )
        .await?;
    let mut by_name: Vec<Submodule> = Vec::new();
    for line in config.stdout_text().lines() {
        let Some((key, value)) = line.split_once(' ') else {
            continue;
        };
        let Some(rest) = key.strip_prefix("submodule.") else {
            continue;
        };
        let Some((name, field)) = rest.rsplit_once('.') else {
            continue;
        };
        let entry = match by_name.iter().position(|s| s.name == name) {
            Some(i) => &mut by_name[i],
            None => {
                by_name.push(Submodule {
                    name: name.to_owned(),
                    path: String::new(),
                    url: String::new(),
                    state: '-',
                });
                let last = by_name.len() - 1;
                &mut by_name[last]
            }
        };
        match field {
            "path" => value.clone_into(&mut entry.path),
            _ => value.clone_into(&mut entry.url),
        }
    }
    let status = git
        .run(dir, Call::read(["submodule", "status"]))
        .await?
        .stdout_text();
    for line in status.lines() {
        let state = line.chars().next().unwrap_or(' ');
        let path = line
            .get(1..)
            .unwrap_or_default()
            .split(' ')
            .nth(1)
            .unwrap_or_default();
        if let Some(s) = by_name.iter_mut().find(|s| s.path == path) {
            s.state = state;
        }
    }
    Ok(by_name)
}

/// Labels of each commit for the history: branches, remote branches, tags, HEAD and stashes.
pub fn labels(refs: &Refs, head: &Head) -> HashMap<Oid, Vec<RefLabel>> {
    let mut map: HashMap<Oid, Vec<RefLabel>> = HashMap::new();
    let mut add = |id: Oid, kind: RefKind, name: String| {
        map.entry(id).or_default().push(RefLabel { kind, name });
    };
    if head.detached()
        && let Some(id) = head.id
    {
        add(id, RefKind::Head, "HEAD".into());
    }
    for b in &refs.branches {
        let kind = if b.is_head {
            RefKind::Head
        } else {
            RefKind::Branch
        };
        add(b.target, kind, b.name.clone());
    }
    for b in &refs.remote_branches {
        add(b.target, RefKind::Remote, b.full());
    }
    for t in &refs.tags {
        add(t.target, RefKind::Tag, t.name.clone());
    }
    for labels in map.values_mut() {
        labels.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
    }
    map
}

fn signature(sig: gix::actor::SignatureRef<'_>) -> Signature {
    let time = sig.time().unwrap_or_default();
    Signature {
        name: sig.name.to_string().trim().to_owned(),
        email: sig.email.to_string().trim().to_owned(),
        time: time.seconds,
        offset: time.offset,
    }
}

/// Everything about a commit except the changed files.
pub fn commit(repo: &gix::Repository, id: Oid) -> Result<CommitDetails, GitError> {
    let commit = repo.find_commit(id).map_err(GitError::read)?;
    let author = commit.author().map_err(GitError::read)?;
    let committer = commit.committer().map_err(GitError::read)?;
    let message = commit.message_raw_sloppy().to_string();
    Ok(CommitDetails {
        id,
        parents: commit.parent_ids().map(gix::Id::detach).collect(),
        author: signature(author),
        committer: signature(committer),
        message: message.trim_end().to_owned(),
        files: Vec::new(),
    })
}

/// The files a commit changed, against its first parent (as SourceTree shows them).
pub async fn changed_files(
    git: &Git,
    dir: &Path,
    id: Oid,
    parent: Option<Oid>,
) -> Result<Vec<FileChange>, GitError> {
    let range: Vec<String> = match parent {
        Some(p) => vec![p.to_string(), id.to_string()],
        None => vec!["--root".into(), id.to_string()],
    };
    let names = git
        .ok(
            dir,
            Call::read([
                "diff-tree",
                "-r",
                "-z",
                "-M",
                "--no-commit-id",
                "--name-status",
            ])
            .args(&range),
        )
        .await?;
    let counts = git
        .ok(
            dir,
            Call::read(["diff-tree", "-r", "-z", "-M", "--no-commit-id", "--numstat"]).args(&range),
        )
        .await?;
    let mut files = parse_name_status(&names.stdout);
    apply_numstat(&mut files, &counts.stdout);
    Ok(files)
}

/// Differences between two commits (or a commit and the working tree, with `to: None`).
pub async fn changed_between(
    git: &Git,
    dir: &Path,
    from: &str,
    to: Option<&str>,
) -> Result<Vec<FileChange>, GitError> {
    let mut range = vec![from.to_owned()];
    if let Some(to) = to {
        range.push(to.to_owned());
    }
    let names = git
        .ok(
            dir,
            Call::read(["diff", "-z", "-M", "--name-status"]).args(&range),
        )
        .await?;
    let counts = git
        .ok(
            dir,
            Call::read(["diff", "-z", "-M", "--numstat"]).args(&range),
        )
        .await?;
    let mut files = parse_name_status(&names.stdout);
    apply_numstat(&mut files, &counts.stdout);
    Ok(files)
}

pub fn parse_name_status(bytes: &[u8]) -> Vec<FileChange> {
    let text = String::from_utf8_lossy(bytes);
    let mut fields = text.split('\0').filter(|f| !f.is_empty());
    let mut files = Vec::new();
    while let Some(code) = fields.next() {
        let letter = code.chars().next().unwrap_or('M');
        let kind = ChangeKind::from_letter(letter).unwrap_or(ChangeKind::Modified);
        let (old_path, path) = if matches!(kind, ChangeKind::Renamed | ChangeKind::Copied) {
            let old = fields.next().unwrap_or_default().to_owned();
            (Some(old), fields.next().unwrap_or_default().to_owned())
        } else {
            (None, fields.next().unwrap_or_default().to_owned())
        };
        files.push(FileChange {
            path,
            old_path,
            kind,
            additions: 0,
            deletions: 0,
            binary: false,
        });
    }
    files
}

/// `--numstat -z`: `add\tdel\tpath\0`, or `add\tdel\t\0old\0new\0` for a rename.
fn apply_numstat(files: &mut [FileChange], bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    let mut fields = text.split('\0');
    while let Some(record) = fields.next() {
        let mut parts = record.splitn(3, '\t');
        let (Some(add), Some(del), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let path = if path.is_empty() {
            let _old = fields.next();
            fields.next().unwrap_or_default()
        } else {
            path
        };
        if let Some(file) = files.iter_mut().find(|f| f.path == path) {
            file.binary = add == "-";
            file.additions = add.parse().unwrap_or(0);
            file.deletions = del.parse().unwrap_or(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["v10", "v2", "V1", "release/2.0", "release/10.0"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["release/2.0", "release/10.0", "V1", "v2", "v10"]);
    }

    #[test]
    fn name_status_and_numstat() {
        let names = b"M\0src/a.rs\0R087\0old.txt\0new.txt\0A\0img.png\0";
        let mut files = parse_name_status(names);
        assert_eq!(files.len(), 3);
        assert_eq!(files[1].old_path.as_deref(), Some("old.txt"));
        assert_eq!(files[1].kind, ChangeKind::Renamed);
        apply_numstat(
            &mut files,
            b"3\t1\tsrc/a.rs\x002\t2\t\0old.txt\0new.txt\0-\t-\timg.png\0",
        );
        assert_eq!((files[0].additions, files[0].deletions), (3, 1));
        assert_eq!(files[1].additions, 2);
        assert!(files[2].binary);
    }
}
