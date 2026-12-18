use serde::{Deserialize, Serialize};

use crate::text::Lang;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub lang: Lang,
    pub theme: ThemeChoice,
    /// Interface scale, in percent.
    pub zoom_percent: u16,
    /// Ask GitHub at startup whether there is a new version.
    pub check_updates: bool,
    /// Version the user decided to skip: it is not announced again.
    pub skipped_version: String,

    /// Path of the `git` executable; empty, the one in the `PATH`.
    pub git_path: String,
    /// Command that opens a file in an editor (`code`, `notepad++`…); empty, the system's default.
    pub editor: String,
    /// Tool for `git difftool` and `git mergetool`; empty, what Git's configuration says.
    pub diff_tool: String,
    pub merge_tool: String,
    /// Command for a terminal in the repository; empty, the system's usual one.
    pub terminal: String,
    /// Fetch every N minutes in the open repositories; 0, never.
    pub auto_fetch_minutes: u32,
    /// Pull with rebase instead of merge.
    pub pull_rebase: bool,
    /// Folder offered for new clones.
    pub clone_dir: String,

    /// Lines of context around each change.
    pub diff_context: u32,
    pub ignore_whitespace: bool,
    pub side_by_side: bool,
    /// File lists as a tree instead of flat.
    pub file_tree: bool,
    /// Push right after a commit.
    pub push_after_commit: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lang: Lang::Es,
            theme: ThemeChoice::Dark,
            zoom_percent: 100,
            check_updates: true,
            skipped_version: String::new(),
            git_path: String::new(),
            editor: String::new(),
            diff_tool: String::new(),
            merge_tool: String::new(),
            terminal: String::new(),
            auto_fetch_minutes: 10,
            pull_rebase: false,
            clone_dir: String::new(),
            diff_context: 3,
            ignore_whitespace: false,
            side_by_side: false,
            file_tree: false,
            push_after_commit: false,
        }
    }
}

impl Settings {
    /// Fixes impossible values from a hand-edited file.
    pub fn sanitized(mut self) -> Self {
        self.zoom_percent = self.zoom_percent.clamp(60, 200);
        self.diff_context = self.diff_context.min(100);
        self.auto_fetch_minutes = self.auto_fetch_minutes.min(24 * 60);
        self
    }
}
