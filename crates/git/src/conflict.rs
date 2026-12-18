//! Conflicts: the three versions of a file and the regions between git's markers, for the
//! three-way editor.

use std::path::Path;

use crate::cli::{Call, Git};
use crate::error::GitError;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictSides {
    pub path: String,
    /// The common ancestor (stage 1).
    pub base: Option<String>,
    /// The current branch (stage 2).
    pub ours: Option<String>,
    /// What is being merged in (stage 3).
    pub theirs: Option<String>,
    /// The file as git left it, with the markers.
    pub merged: String,
    pub binary: bool,
}

async fn stage(git: &Git, dir: &Path, n: u8, path: &str) -> Result<Option<Vec<u8>>, GitError> {
    let output = git
        .run(dir, Call::read(["show".to_owned(), format!(":{n}:{path}")]))
        .await?;
    Ok(output.success().then_some(output.stdout))
}

pub async fn read(git: &Git, dir: &Path, path: &str) -> Result<ConflictSides, GitError> {
    let base = stage(git, dir, 1, path).await?;
    let ours = stage(git, dir, 2, path).await?;
    let theirs = stage(git, dir, 3, path).await?;
    let merged = tokio::fs::read(dir.join(path)).await.unwrap_or_default();
    let binary = [&base, &ours, &theirs]
        .into_iter()
        .flatten()
        .chain(std::iter::once(&merged))
        .any(|b| b.contains(&0));
    let text = |b: Option<Vec<u8>>| b.map(|b| String::from_utf8_lossy(&b).into_owned());
    Ok(ConflictSides {
        path: path.to_owned(),
        base: text(base),
        ours: text(ours),
        theirs: text(theirs),
        merged: String::from_utf8_lossy(&merged).into_owned(),
        binary,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chunk {
    Common(String),
    Conflict {
        ours: String,
        base: Option<String>,
        theirs: String,
        /// The labels after the markers (`HEAD`, the branch…).
        ours_label: String,
        theirs_label: String,
    },
}

/// How a conflict region is resolved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pick {
    #[default]
    Unresolved,
    Ours,
    Theirs,
    OursThenTheirs,
    TheirsThenOurs,
    Base,
}

/// Splits a file with conflict markers. Lines keep their line ends.
pub fn parse_markers(text: &str) -> Vec<Chunk> {
    enum State {
        Common,
        Ours,
        Base,
        Theirs,
    }
    let mut chunks = Vec::new();
    let mut state = State::Common;
    let (mut common, mut ours, mut base, mut theirs) =
        (String::new(), String::new(), None::<String>, String::new());
    let mut ours_label = String::new();
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        match state {
            State::Common if bare.starts_with("<<<<<<<") => {
                if !common.is_empty() {
                    chunks.push(Chunk::Common(std::mem::take(&mut common)));
                }
                ours_label = bare.trim_start_matches('<').trim().to_owned();
                state = State::Ours;
            }
            State::Common => common.push_str(line),
            State::Ours if bare.starts_with("|||||||") => {
                base = Some(String::new());
                state = State::Base;
            }
            State::Ours | State::Base if bare.starts_with("=======") => state = State::Theirs,
            State::Ours => ours.push_str(line),
            State::Base => base.get_or_insert_default().push_str(line),
            State::Theirs if bare.starts_with(">>>>>>>") => {
                let theirs_label = bare.trim_start_matches('>').trim().to_owned();
                chunks.push(Chunk::Conflict {
                    ours: std::mem::take(&mut ours),
                    base: base.take(),
                    theirs: std::mem::take(&mut theirs),
                    ours_label: std::mem::take(&mut ours_label),
                    theirs_label,
                });
                state = State::Common;
            }
            State::Theirs => theirs.push_str(line),
        }
    }
    // A marker that never closed: what was read stays as it was.
    match state {
        State::Common => {}
        _ => {
            common.push_str(&format!("<<<<<<< {ours_label}\n{ours}"));
            if let Some(base) = base {
                common.push_str(&format!("|||||||\n{base}"));
            }
            common.push_str(&format!("=======\n{theirs}"));
        }
    }
    if !common.is_empty() {
        chunks.push(Chunk::Common(common));
    }
    chunks
}

/// The file with each region resolved as chosen. `None` while one is still unresolved.
pub fn resolve(chunks: &[Chunk], picks: &[Pick]) -> Option<String> {
    let mut out = String::new();
    let mut n = 0;
    for chunk in chunks {
        match chunk {
            Chunk::Common(text) => out.push_str(text),
            Chunk::Conflict {
                ours, base, theirs, ..
            } => {
                match picks.get(n).copied().unwrap_or_default() {
                    Pick::Unresolved => return None,
                    Pick::Ours => out.push_str(ours),
                    Pick::Theirs => out.push_str(theirs),
                    Pick::OursThenTheirs => {
                        out.push_str(ours);
                        out.push_str(theirs);
                    }
                    Pick::TheirsThenOurs => {
                        out.push_str(theirs);
                        out.push_str(ours);
                    }
                    Pick::Base => out.push_str(base.as_deref().unwrap_or_default()),
                }
                n += 1;
            }
        }
    }
    Some(out)
}

pub fn count(chunks: &[Chunk]) -> usize {
    chunks
        .iter()
        .filter(|c| matches!(c, Chunk::Conflict { .. }))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str =
        "a\n<<<<<<< HEAD\nours\n||||||| base\nold\n=======\ntheirs\n>>>>>>> feature\nz\n";

    #[test]
    fn markers_and_resolution() {
        let chunks = parse_markers(FILE);
        assert_eq!(chunks.len(), 3);
        let Chunk::Conflict {
            ours,
            base,
            theirs,
            ours_label,
            theirs_label,
        } = &chunks[1]
        else {
            panic!()
        };
        assert_eq!((ours.as_str(), theirs.as_str()), ("ours\n", "theirs\n"));
        assert_eq!(base.as_deref(), Some("old\n"));
        assert_eq!(
            (ours_label.as_str(), theirs_label.as_str()),
            ("HEAD", "feature")
        );
        assert_eq!(count(&chunks), 1);
        assert_eq!(resolve(&chunks, &[Pick::Unresolved]), None);
        assert_eq!(resolve(&chunks, &[Pick::Theirs]).unwrap(), "a\ntheirs\nz\n");
        assert_eq!(
            resolve(&chunks, &[Pick::OursThenTheirs]).unwrap(),
            "a\nours\ntheirs\nz\n"
        );
    }

    #[test]
    fn an_unclosed_marker_is_kept() {
        let chunks = parse_markers("x\n<<<<<<< HEAD\nhalf\n");
        assert_eq!(count(&chunks), 0);
        assert_eq!(
            resolve(&chunks, &[]).unwrap(),
            "x\n<<<<<<< HEAD\nhalf\n=======\n"
        );
    }
}
