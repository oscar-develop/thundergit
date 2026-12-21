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
    /// Height of the staged files list, where the user left the bar; 0, the default.
    pub staged_height: f32,

    /// Which terminal the Terminal button opens.
    pub terminal_kind: TerminalKind,
    /// Accounts on hosting services. Their tokens are in the system keyring, never here.
    pub accounts: Vec<Account>,
    /// Commands of the user's, offered in the menus of commits and files.
    pub custom_actions: Vec<CustomAction>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalKind {
    /// Git Bash when Git for Windows has it, the system's usual terminal otherwise.
    #[default]
    Auto,
    GitBash,
    WindowsTerminal,
    PowerShell,
    Cmd,
    /// The command in `Settings::terminal`.
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    GitHub,
    GitLab,
}

impl Provider {
    pub const ALL: [Self; 2] = [Self::GitHub, Self::GitLab];

    pub fn name(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
        }
    }

    pub fn default_host(self) -> &'static str {
        match self {
            Self::GitHub => "github.com",
            Self::GitLab => "gitlab.com",
        }
    }
}

/// How the repositories of an account are cloned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Https,
    Ssh,
}

/// An account on GitHub or GitLab (the public ones, GitHub Enterprise or a GitLab of one's own).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub provider: Provider,
    /// `github.com`, `gitlab.com`, `git.example.com`…
    pub host: String,
    /// The login, as the service gives it.
    pub user: String,
    /// The name to show; may be empty.
    pub name: String,
    pub protocol: Protocol,
    /// The server is reached over plain HTTP (a company server without TLS).
    pub http: bool,
}

impl Account {
    /// The host with `http://` in front when it has no TLS, as the API functions take it.
    pub fn address(&self) -> String {
        if self.http {
            format!("http://{}", self.host)
        } else {
            self.host.clone()
        }
    }

    /// The key of its token in the system keyring.
    pub fn secret_key(&self) -> String {
        format!(
            "account:{}:{}:{}",
            self.provider.name().to_lowercase(),
            self.host.to_lowercase(),
            self.user
        )
    }

    pub fn label(&self) -> String {
        format!("{} · {}@{}", self.provider.name(), self.user, self.host)
    }
}

/// A command of the user's. In `args`, `$REPO` is the repository's folder, `$SHA` the
/// selected commit, `$FILE` the selected file and `$BRANCH` the current branch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomAction {
    pub name: String,
    pub program: String,
    pub args: String,
    /// Waits for it and shows what it wrote; otherwise it is started and left alone.
    pub show_output: bool,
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
            staged_height: 0.0,
            terminal_kind: TerminalKind::Auto,
            accounts: Vec::new(),
            custom_actions: Vec::new(),
        }
    }
}

impl Settings {
    /// Fixes impossible values from a hand-edited file.
    pub fn sanitized(mut self) -> Self {
        self.zoom_percent = self.zoom_percent.clamp(60, 200);
        self.diff_context = self.diff_context.min(100);
        self.auto_fetch_minutes = self.auto_fetch_minutes.min(24 * 60);
        // Before there was a choice of terminal, a command typed meant "use this one".
        if self.terminal_kind == TerminalKind::Auto && !self.terminal.trim().is_empty() {
            self.terminal_kind = TerminalKind::Custom;
        }
        self.accounts
            .retain(|a| !a.host.trim().is_empty() && !a.user.trim().is_empty());
        self
    }
}
