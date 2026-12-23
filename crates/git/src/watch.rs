//! Watches the working tree and `.git` so the window refreshes by itself when something changes
//! from outside (an editor, a terminal). Events are gathered for a moment before telling, and
//! ignored files (`target/`, `node_modules/`…) never trigger anything.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use notify::{Config, RecommendedWatcher, RecursiveMode, Watcher as _};

/// Quiet time before telling: a save or a checkout makes many events in a row.
const QUIET: Duration = Duration::from_millis(300);
/// Even with constant events (a build writing files), it tells at least this often.
const MAX_WAIT: Duration = Duration::from_secs(2);

/// What changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// Files of the working tree: the status must be read again.
    pub worktree: bool,
    /// Refs, HEAD, the index or the operation in progress.
    pub repo: bool,
}

/// Stops watching when dropped.
pub struct Watcher {
    _inner: RecommendedWatcher,
}

impl Watcher {
    pub fn start(
        workdir: &Path,
        git_dir: &Path,
        on_change: impl Fn(Change) + Send + 'static,
    ) -> notify::Result<Self> {
        let (tx, rx) = mpsc::channel::<PathBuf>();
        let mut inner = RecommendedWatcher::new(
            move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event
                    && !matches!(event.kind, notify::EventKind::Access(_))
                {
                    for path in event.paths {
                        let _ = tx.send(path);
                    }
                }
                // For git a link is a file: what it points to isn't of the repository, and it could
                // be half the disk.
            },
            Config::default().with_follow_symlinks(false),
        )?;
        // On Linux each folder is watched on its own. If one can't be (no permission, or the
        // system's limit), the others still are.
        if let Err(e) = inner.watch(workdir, RecursiveMode::Recursive) {
            log::warn!(
                "not everything in {} can be watched: {e}",
                workdir.display()
            );
        }
        if !git_dir.starts_with(workdir) {
            inner.watch(git_dir, RecursiveMode::Recursive)?;
        }
        let classifier = Classifier::new(workdir, git_dir);
        std::thread::Builder::new()
            .name("watcher".into())
            .spawn(move || debounce(&rx, classifier, on_change))
            .map_err(|e| notify::Error::generic(&e.to_string()))?;
        Ok(Self { _inner: inner })
    }
}

fn debounce(rx: &mpsc::Receiver<PathBuf>, mut classifier: Classifier, on_change: impl Fn(Change)) {
    let mut pending = Change::default();
    let mut first: Option<Instant> = None;
    loop {
        let timeout = match first {
            Some(start) => QUIET.min(MAX_WAIT.saturating_sub(start.elapsed())),
            None => Duration::from_secs(3600),
        };
        match rx.recv_timeout(timeout) {
            Ok(path) => {
                let change = classifier.classify(&path);
                if change != Change::default() {
                    pending.worktree |= change.worktree;
                    pending.repo |= change.repo;
                    first.get_or_insert_with(Instant::now);
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if first.take().is_some() {
                    on_change(std::mem::take(&mut pending));
                }
            }
            // The watcher is gone: the repository was closed.
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Decides which events matter, with the `.gitignore` of each folder read once.
pub struct Classifier {
    workdir: PathBuf,
    git_dir: PathBuf,
    /// The rules of each folder, `None` when it has no `.gitignore`.
    rules: HashMap<PathBuf, Option<Gitignore>>,
    /// `.git/info/exclude` and the user's global excludes.
    global: Gitignore,
}

impl Classifier {
    pub fn new(workdir: &Path, git_dir: &Path) -> Self {
        let mut builder = GitignoreBuilder::new(workdir);
        builder.add(git_dir.join("info").join("exclude"));
        let (global, _) = Gitignore::global();
        let mut this = Self {
            workdir: workdir.to_owned(),
            git_dir: git_dir.to_owned(),
            rules: HashMap::new(),
            global: builder.build().unwrap_or_else(|_| Gitignore::empty()),
        };
        if !global.is_empty() {
            let mut merged = GitignoreBuilder::new(workdir);
            merged.add(git_dir.join("info").join("exclude"));
            if let Some(path) = global_excludes_path() {
                merged.add(path);
            }
            this.global = merged.build().unwrap_or(global);
        }
        this
    }

    pub fn classify(&mut self, path: &Path) -> Change {
        if let Ok(inside) = path.strip_prefix(&self.git_dir) {
            return Change {
                worktree: false,
                repo: git_dir_matters(inside),
            };
        }
        let Ok(relative) = path.strip_prefix(&self.workdir) else {
            return Change::default();
        };
        // A nested repository's own `.git` (a submodule) doesn't change this one.
        if relative.components().any(|c| c.as_os_str() == ".git") {
            return Change::default();
        }
        if relative.file_name().is_some_and(|n| n == ".gitignore") {
            self.rules
                .remove(relative.parent().unwrap_or(Path::new("")));
            return Change {
                worktree: true,
                repo: false,
            };
        }
        if self.ignored(relative) {
            return Change::default();
        }
        Change {
            worktree: true,
            repo: false,
        }
    }

    fn ignored(&mut self, relative: &Path) -> bool {
        let full = self.workdir.join(relative);
        let is_dir = full.is_dir();
        if self
            .global
            .matched_path_or_any_parents(&full, is_dir)
            .is_ignore()
        {
            return true;
        }
        // From the deepest folder up: the closest `.gitignore` wins, as in git.
        let mut folder = relative.parent();
        while let Some(dir) = folder {
            let rules = self
                .rules
                .entry(dir.to_owned())
                .or_insert_with(|| load_rules(&self.workdir, dir));
            if let Some(rules) = rules {
                let matched = rules.matched_path_or_any_parents(&full, is_dir);
                if matched.is_ignore() {
                    return true;
                }
                if matched.is_whitelist() {
                    return false;
                }
            }
            folder = dir.parent();
        }
        false
    }
}

fn load_rules(workdir: &Path, dir: &Path) -> Option<Gitignore> {
    let base = workdir.join(dir);
    let file = base.join(".gitignore");
    if !file.is_file() {
        return None;
    }
    let mut builder = GitignoreBuilder::new(&base);
    builder.add(file);
    builder.build().ok()
}

fn global_excludes_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .map_or_else(|| PathBuf::from(&home).join(".config"), PathBuf::from);
    let path = xdg.join("git").join("ignore");
    path.is_file().then_some(path)
}

/// Inside `.git`, only what changes the refs, HEAD, the index or the state matters: not the
/// objects being written, the logs or the locks.
fn git_dir_matters(inside: &Path) -> bool {
    let text = inside.to_string_lossy().replace('\\', "/");
    if text.is_empty() {
        return false;
    }
    if text.ends_with(".lock")
        || text.starts_with("objects")
        || text.starts_with("logs")
        || text.starts_with("thundergit-rebase")
        || text.starts_with("modules")
        || text.starts_with("lfs")
        || text.contains("config.thundergit-check")
        || text == "FETCH_HEAD"
        || text == "gc.log"
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_files_and_git_internals() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = root.join(".git");
        std::fs::create_dir_all(git.join("info")).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
        std::fs::write(
            root.join("sub").join(".gitignore"),
            "local.txt\n!keep.log\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        let mut c = Classifier::new(root, &git);
        assert!(c.classify(&root.join("src").join("main.rs")).worktree);
        assert_eq!(
            c.classify(&root.join("target").join("x.o")),
            Change::default()
        );
        assert_eq!(c.classify(&root.join("a.log")), Change::default());
        assert_eq!(
            c.classify(&root.join("sub").join("local.txt")),
            Change::default()
        );
        assert!(c.classify(&root.join("sub").join("keep.log")).worktree);
        assert!(c.classify(&git.join("HEAD")).repo);
        assert!(
            c.classify(&git.join("refs").join("heads").join("main"))
                .repo
        );
        assert!(c.classify(&git.join("index")).repo);
        assert_eq!(
            c.classify(&git.join("objects").join("ab")),
            Change::default()
        );
        assert_eq!(c.classify(&git.join("index.lock")), Change::default());
    }
}
