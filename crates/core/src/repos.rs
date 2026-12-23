//! The saved repositories and the session (which ones were open).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Recent commit messages kept per repository.
pub const RECENT_MESSAGES: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoEntry {
    pub path: PathBuf,
    /// Name shown; by default the folder's.
    pub name: String,
    /// Group in the repository list; empty, none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    /// Latest commit messages, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
}

impl RepoEntry {
    pub fn new(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Self {
            path,
            name,
            folder: String::new(),
            messages: Vec::new(),
        }
    }

    /// Records a commit message as the most recent.
    pub fn remember_message(&mut self, message: &str) {
        let message = message.trim();
        if message.is_empty() {
            return;
        }
        self.messages.retain(|m| m != message);
        self.messages.insert(0, message.to_owned());
        self.messages.truncate(RECENT_MESSAGES);
    }
}

/// What was open when ThunderGit closed, to restore it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// Open repository tabs, in order.
    pub tabs: Vec<PathBuf>,
    /// Active tab; `None`, the repository list.
    pub active: Option<usize>,
    /// View of each repository (`status`, `history`, `search`), by path.
    pub views: BTreeMap<String, String>,
    /// Sizes of the split panels, by name.
    pub splits: BTreeMap<String, f32>,
    /// Folders of the repository list left collapsed.
    pub folded: BTreeSet<String>,
    /// The folders of the list as the user arranged them.
    pub folder_order: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_deduplicated_and_capped() {
        let mut repo = RepoEntry::new(PathBuf::from("/tmp/demo"));
        assert_eq!(repo.name, "demo");
        for i in 0..30 {
            repo.remember_message(&format!("m{i}"));
        }
        repo.remember_message("m10");
        repo.remember_message("   ");
        assert_eq!(repo.messages.len(), RECENT_MESSAGES);
        assert_eq!(repo.messages[0], "m10");
        assert_eq!(repo.messages.iter().filter(|m| *m == "m10").count(), 1);
    }
}
