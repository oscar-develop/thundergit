//! The history: walked with gix (no process, no parsing) and handed over in pages while the
//! walk goes on, with the graph computed on the way. The first rows are on screen long before
//! a big history has been read.
//!
//! Searching (message, author, content) and the history of one file go through `git log`, which
//! has the exact semantics users expect from `--grep`, `-S`, `-G` and `--follow`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use gix::revision::walk::Sorting;
use gix::traverse::commit::simple::CommitTimeOrder;
use thundergit_core::search::{fold, marked};
use tokio_util::sync::CancellationToken;

use crate::cli::{Call, Git};
use crate::error::GitError;
use crate::graph::{GraphBuilder, GraphRow};
use crate::model::{CommitRow, Oid};

/// The first page is small so it's on screen at once; the rest come in bigger pages.
pub const FIRST_PAGE: usize = 300;
pub const PAGE: usize = 5000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    /// Newest first, as the commits arrive (`git log --date-order` in practice).
    #[default]
    Date,
    /// Children before parents and branches kept together (`--topo-order`).
    Topo,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogQuery {
    /// Every branch, or only HEAD.
    pub all: bool,
    /// Include the remote branches (with `all`).
    pub remotes: bool,
    pub order: Order,
}

/// A page of the history.
#[derive(Clone, Debug, Default)]
pub struct LogPage {
    pub rows: Vec<CommitRow>,
    /// One per row; empty when the result has no graph (a search).
    pub graph: Vec<GraphRow>,
    pub done: bool,
}

#[derive(Default)]
struct Interner(HashMap<Vec<u8>, Arc<str>>);

impl Interner {
    fn get(&mut self, bytes: &[u8]) -> Arc<str> {
        if let Some(s) = self.0.get(bytes) {
            return Arc::clone(s);
        }
        let s: Arc<str> = Arc::from(String::from_utf8_lossy(bytes).trim());
        self.0.insert(bytes.to_vec(), Arc::clone(&s));
        s
    }
}

/// The commits the walk starts from.
pub fn tips(repo: &gix::Repository, query: &LogQuery) -> Result<Vec<Oid>, GitError> {
    let mut tips = Vec::new();
    if let Ok(head) = repo.head_id() {
        tips.push(head.detach());
    }
    if query.all {
        let refs = repo.references().map_err(GitError::read)?;
        let mut add = |iter: gix::reference::iter::Iter<'_, '_>| {
            for mut r in iter.flatten() {
                if let Ok(id) = r.peel_to_id() {
                    // Tags may point to trees or blobs: only commits start a walk.
                    if let Ok(object) = id.object()
                        && object.kind == gix::object::Kind::Commit
                    {
                        tips.push(id.detach());
                    }
                }
            }
        };
        if let Ok(iter) = refs.local_branches() {
            add(iter);
        }
        if query.remotes
            && let Ok(iter) = refs.remote_branches()
        {
            add(iter);
        }
        if let Ok(iter) = refs.tags() {
            add(iter);
        }
    }
    tips.sort();
    tips.dedup();
    Ok(tips)
}

/// Walks the history and calls `page` with each page. `page` returns `false` to stop.
pub fn walk(
    repo: &gix::Repository,
    query: &LogQuery,
    cancel: &CancellationToken,
    mut page: impl FnMut(LogPage) -> bool,
) -> Result<usize, GitError> {
    let tips = tips(repo, query)?;
    if tips.is_empty() {
        page(LogPage {
            done: true,
            ..LogPage::default()
        });
        return Ok(0);
    }
    let sorting = match query.order {
        Order::Date => Sorting::ByCommitTime(CommitTimeOrder::NewestFirst),
        Order::Topo => Sorting::TopoOrder,
    };
    let walk = repo
        .rev_walk(tips)
        .sorting(sorting)
        .use_commit_graph(true)
        .all()
        .map_err(GitError::read)?;
    let mut graph = GraphBuilder::default();
    let mut names = Interner::default();
    let mut current = LogPage::default();
    let mut size = FIRST_PAGE;
    let mut total = 0;
    for info in walk {
        if cancel.is_cancelled() {
            return Err(GitError::Cancelled);
        }
        let info = match info {
            Ok(info) => info,
            Err(e) => {
                // A shallow clone or a missing object ends the walk, not the window.
                log::warn!("history walk stopped: {e}");
                break;
            }
        };
        let parents: Vec<Oid> = info.parent_ids.iter().copied().collect();
        let id = info.id;
        let Ok(commit) = repo.find_commit(id) else {
            continue;
        };
        let (author, email, time, offset) = match commit.author() {
            Ok(sig) => {
                let t = sig.time().unwrap_or_default();
                (
                    names.get(sig.name),
                    names.get(sig.email),
                    t.seconds,
                    t.offset,
                )
            }
            Err(_) => (names.get(b"?"), names.get(b""), 0, 0),
        };
        let summary = commit
            .message()
            .map(|m| m.summary().to_string())
            .unwrap_or_default();
        current.graph.push(graph.push(id, &parents));
        current.rows.push(CommitRow {
            id,
            parents,
            author,
            email,
            time,
            offset,
            summary,
        });
        total += 1;
        if current.rows.len() >= size {
            size = PAGE;
            if !page(std::mem::take(&mut current)) {
                return Ok(total);
            }
        }
    }
    current.done = true;
    page(current);
    Ok(total)
}

/// What to look for with `git log`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub all: bool,
    /// In the message.
    pub message: String,
    pub author: String,
    /// Commits that add or remove this text (`-S`).
    pub content: String,
    /// Commits whose diff matches this regular expression (`-G`).
    pub regex: String,
    /// Only commits that touch this path, following renames.
    pub path: String,
    /// A commit hash or its beginning.
    pub hash: String,
}

impl SearchQuery {
    pub fn is_empty(&self) -> bool {
        self.message.is_empty()
            && self.author.is_empty()
            && self.content.is_empty()
            && self.regex.is_empty()
            && self.path.is_empty()
            && self.hash.is_empty()
    }
}

/// `%H %P %an %ae %at %s`, separated by 0x1f; records separated by NUL.
const FORMAT: &str = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%s";

/// A letter with or without accents, as git's regular expressions: bytes, not letters, so it can't
/// be a set in brackets. `None` if it is not a letter that can have them.
fn letter(c: char, [open, or, close]: [&str; 3]) -> Option<String> {
    let plain = fold(c.encode_utf8(&mut [0; 4])).chars().next()?;
    let mut out = format!("{open}{plain}");
    let mut any = false;
    for c in marked(plain) {
        any = true;
        out.push_str(or);
        out.push(c);
    }
    out.push_str(close);
    any.then_some(out)
}

/// The basic regular expression the user wrote, with its letters matching with any accent too.
/// What is escaped or in brackets stays as it is.
fn any_accent(text: &str) -> String {
    const GROUP: [&str; 3] = [r"\(", r"\|", r"\)"];
    // The groups added here would change the number of the ones it refers to.
    let refers = |w: &[u8]| w[0] == b'\\' && w[1].is_ascii_digit();
    if text.as_bytes().windows(2).any(refers) {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        match c {
            '\\' => {
                out.push(c);
                out.extend(rest.next());
            }
            '[' if rest.as_str().contains(']') => {
                out.push(c);
                for c in rest.by_ref() {
                    out.push(c);
                    if c == ']' && !out.ends_with("[]") && !out.ends_with("[^]") {
                        break;
                    }
                }
            }
            _ => match letter(c, GROUP) {
                Some(letter) => out.push_str(&letter),
                None => out.push(c),
            },
        }
    }
    out
}

/// An extended regular expression that matches this text, with any accent.
fn literal_any_accent(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if let Some(letter) = letter(c, ["(", "|", ")"]) {
            out.push_str(&letter);
            continue;
        }
        if r"\^$.|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub async fn search(
    git: &Git,
    dir: &Path,
    query: &SearchQuery,
    cancel: &CancellationToken,
    mut page: impl FnMut(LogPage),
) -> Result<usize, GitError> {
    let mut call = Call::read([
        "log",
        "-z",
        FORMAT,
        "--regexp-ignore-case",
        "--basic-regexp",
    ]);
    if !query.hash.trim().is_empty() {
        call = call.args(["--no-walk", query.hash.trim()]);
    } else if query.all {
        call = call.arg("--all");
    }
    if !query.message.trim().is_empty() {
        call = call.arg(format!("--grep={}", any_accent(query.message.trim())));
    }
    if !query.author.trim().is_empty() {
        call = call.arg(format!("--author={}", any_accent(query.author.trim())));
    }
    if !query.content.is_empty() {
        call = call.args([
            "--pickaxe-regex".to_owned(),
            format!("-S{}", literal_any_accent(&query.content)),
        ]);
    }
    if !query.regex.is_empty() {
        call = call.arg(format!("-G{}", query.regex));
    }
    if !query.path.trim().is_empty() {
        call = call.args(["--follow", "--", query.path.trim()]);
    }
    let call = call.cancel(Some(cancel.clone()));
    let mut names = Interner::default();
    let mut pending: Vec<u8> = Vec::new();
    let mut current = LogPage::default();
    let mut total = 0;
    let mut size = FIRST_PAGE;
    let output = git
        .stream(dir, call, |chunk| {
            pending.extend_from_slice(chunk);
            while let Some(end) = pending.iter().position(|b| *b == 0) {
                let record: Vec<u8> = pending.drain(..=end).collect();
                if let Some(row) = parse_record(&record[..record.len() - 1], &mut names) {
                    current.rows.push(row);
                    total += 1;
                }
                if current.rows.len() >= size {
                    size = PAGE;
                    page(std::mem::take(&mut current));
                }
            }
        })
        .await?;
    if !pending.is_empty()
        && let Some(row) = parse_record(&pending, &mut names)
    {
        current.rows.push(row);
        total += 1;
    }
    // A bad regular expression or an unknown hash: git explains it.
    if !output.success() && total == 0 && !output.stderr.trim().is_empty() {
        return Err(GitError::Failed {
            command: "log".into(),
            code: output.code,
            output: output.stderr,
        });
    }
    current.done = true;
    page(current);
    Ok(total)
}

fn parse_record(record: &[u8], names: &mut Interner) -> Option<CommitRow> {
    let record = record.strip_prefix(b"\n").unwrap_or(record);
    let mut parts = record.split(|b| *b == 0x1f);
    let id = Oid::from_hex(parts.next()?.trim_ascii()).ok()?;
    let parents = parts
        .next()?
        .split(|b| *b == b' ')
        .filter_map(|p| Oid::from_hex(p).ok())
        .collect();
    let author = names.get(parts.next()?);
    let email = names.get(parts.next()?);
    let time = std::str::from_utf8(parts.next()?)
        .ok()?
        .trim()
        .parse()
        .unwrap_or(0);
    let summary = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
    Some(CommitRow {
        id,
        parents,
        author,
        email,
        time,
        offset: 0,
        summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_with_any_accent() {
        assert_eq!(any_accent("b.*"), "b.*");
        assert_eq!(any_accent("Ĥb"), r"\(h\|ĥ\|Ĥ\)b");
        assert_eq!(any_accent(r"\wh[]h]"), r"\w\(h\|ĥ\|Ĥ\)[]h]");
        assert_eq!(any_accent(r"\(h\)\1"), r"\(h\)\1");
        assert_eq!(literal_any_accent("f(H)"), r"f\((h|ĥ|Ĥ)\)");
    }

    #[test]
    fn a_log_record() {
        let mut names = Interner::default();
        let hash = "a".repeat(40);
        let record = format!(
            "{hash}\x1f{} {}\x1fAna\x1fana@x.es\x1f1700000000\x1fFix: it",
            "b".repeat(40),
            "c".repeat(40)
        );
        let row = parse_record(record.as_bytes(), &mut names).unwrap();
        assert_eq!(row.id.to_string(), hash);
        assert_eq!(row.parents.len(), 2);
        assert_eq!(&*row.author, "Ana");
        assert_eq!(row.time, 1_700_000_000);
        assert_eq!(row.summary, "Fix: it");
        assert!(parse_record(b"garbage", &mut names).is_none());
    }
}
