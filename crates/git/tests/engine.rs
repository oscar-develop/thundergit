//! The engine against real repositories created in temporary folders with the system's git.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use thundergit_core::link::Poll;
use thundergit_git::cli::Call;
use thundergit_git::diff::{self, DiffOptions, DiffTarget, Selection};
use thundergit_git::log::{self, LogQuery, Order};
use thundergit_git::ops::{self, MergeMode, Op, OpContext, ResetMode, TodoAction, TodoItem};
use thundergit_git::{
    ChangeKind, Git, GitError, InProgress, RepoCmd, RepoEvt, RepoSession, conflict, detect, read,
    status,
};
use tokio_util::sync::CancellationToken;

fn git() -> Git {
    Git::new(detect::locate(""))
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

async fn sh(dir: &Path, args: &[&str]) -> String {
    git()
        .ok(dir, Call::new(args))
        .await
        .unwrap_or_else(|e| panic!("git {args:?}: {e}"))
        .stdout_text()
}

async fn new_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    sh(p, &["init", "-q", "--initial-branch=main"]).await;
    for (k, v) in [
        ("user.name", "Tester"),
        ("user.email", "tester@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
        ("tag.gpgsign", "false"),
    ] {
        sh(p, &["config", k, v]).await;
    }
    dir
}

async fn commit_file(dir: &Path, name: &str, text: &str, message: &str) {
    // Each commit gets its own second, so date order is the same on every run.
    static CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1_700_000_000);
    let when = format!(
        "{} +0000",
        CLOCK.fetch_add(60, std::sync::atomic::Ordering::Relaxed)
    );
    std::fs::write(dir.join(name), text).unwrap();
    sh(dir, &["add", name]).await;
    git()
        .ok(
            dir,
            Call::new(["commit", "-q", "-m", message])
                .env("GIT_AUTHOR_DATE", &when)
                .env("GIT_COMMITTER_DATE", &when),
        )
        .await
        .unwrap();
}

async fn op(dir: &Path, op: &Op) -> Result<String, GitError> {
    let repo = read::open(dir).unwrap().to_thread_local();
    let state = read::in_progress(&repo);
    let git_dir = repo.git_dir().to_owned();
    let git = git();
    let cx = OpContext {
        git: &git,
        dir,
        git_dir: &git_dir,
        state,
        progress: None,
        cancel: CancellationToken::new(),
    };
    ops::run(op, &cx).await
}

fn state(dir: &Path) -> InProgress {
    read::in_progress(&read::open(dir).unwrap().to_thread_local())
}

fn head_summary(dir: &Path) -> String {
    let repo = read::open(dir).unwrap().to_thread_local();
    let id = repo.head_id().unwrap().detach();
    read::commit(&repo, id).unwrap().message
}

#[test]
fn commit_branch_checkout_and_refs() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        commit_file(p, "a.txt", "one\n", "First").await;
        std::fs::write(p.join("b.txt"), "b\n").unwrap();
        op(p, &Op::Stage(vec!["b.txt".into()])).await.unwrap();
        op(
            p,
            &Op::Commit {
                message: "Second\n\nWith a body".into(),
                amend: false,
                sign: false,
                author: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(head_summary(p), "Second\n\nWith a body");
        op(
            p,
            &Op::CreateBranch {
                name: "feature/x".into(),
                start: None,
                checkout: true,
            },
        )
        .await
        .unwrap();
        op(
            p,
            &Op::Tag {
                name: "v1.0".into(),
                target: "HEAD".into(),
                message: Some("Release".into()),
                force: false,
            },
        )
        .await
        .unwrap();
        op(
            p,
            &Op::Tag {
                name: "light".into(),
                target: "HEAD~1".into(),
                message: None,
                force: false,
            },
        )
        .await
        .unwrap();
        let repo = read::open(p).unwrap().to_thread_local();
        let head = read::head(&repo);
        assert_eq!(head.branch.as_deref(), Some("feature/x"));
        let refs = read::refs(&repo).unwrap();
        let names: Vec<_> = refs.branches.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["feature/x", "main"]);
        assert!(refs.branches[0].is_head);
        let v1 = refs.tags.iter().find(|t| t.name == "v1.0").unwrap();
        assert!(v1.annotated);
        assert_eq!(v1.target, head.id.unwrap());
        assert!(
            !refs
                .tags
                .iter()
                .find(|t| t.name == "light")
                .unwrap()
                .annotated
        );
        let labels = read::labels(&refs, &head);
        assert_eq!(labels[&head.id.unwrap()].len(), 3);

        op(p, &Op::Checkout("main".into())).await.unwrap();
        op(
            p,
            &Op::RenameBranch {
                old: "feature/x".into(),
                new: "feature/y".into(),
            },
        )
        .await
        .unwrap();
        op(
            p,
            &Op::DeleteBranch {
                name: "feature/y".into(),
                force: false,
            },
        )
        .await
        .unwrap();
        op(
            p,
            &Op::DeleteTag {
                name: "light".into(),
                remote: None,
            },
        )
        .await
        .unwrap();
        let refs = read::refs(&read::open(p).unwrap().to_thread_local()).unwrap();
        assert_eq!(refs.branches.len(), 1);
        assert_eq!(refs.tags.len(), 1);

        // Amend keeps one commit.
        op(
            p,
            &Op::Commit {
                message: "Second, amended".into(),
                amend: true,
                sign: false,
                author: Some("Other <other@example.com>".into()),
            },
        )
        .await
        .unwrap();
        let repo = read::open(p).unwrap().to_thread_local();
        let c = read::commit(&repo, repo.head_id().unwrap().detach()).unwrap();
        assert_eq!(c.message, "Second, amended");
        assert_eq!(c.author.name, "Other");
        assert_eq!(c.parents.len(), 1);
    });
}

#[test]
fn merge_without_and_with_conflict() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        commit_file(p, "f.txt", "base\n", "Base").await;
        sh(p, &["checkout", "-q", "-b", "side"]).await;
        commit_file(p, "side.txt", "s\n", "Side file").await;
        commit_file(p, "f.txt", "theirs\n", "Theirs").await;
        sh(p, &["checkout", "-q", "main"]).await;
        commit_file(p, "other.txt", "o\n", "Other").await;

        // No-ff merge of a branch without conflicts on a copy.
        sh(p, &["branch", "clean", "side~1"]).await;
        op(
            p,
            &Op::Merge {
                target: "clean".into(),
                mode: MergeMode::NoFastForward,
                message: Some("Merge clean".into()),
            },
        )
        .await
        .unwrap();
        let repo = read::open(p).unwrap().to_thread_local();
        let merged = read::commit(&repo, repo.head_id().unwrap().detach()).unwrap();
        assert_eq!(merged.parents.len(), 2);
        assert_eq!(merged.message, "Merge clean");

        // Now one with a conflict.
        commit_file(p, "f.txt", "ours\n", "Ours").await;
        let failed = op(
            p,
            &Op::Merge {
                target: "side".into(),
                mode: MergeMode::FastForward,
                message: None,
            },
        )
        .await;
        assert!(failed.is_err());
        assert_eq!(state(p), InProgress::Merge);
        let st = status::read(&git(), p).await.unwrap();
        let conflicts: Vec<_> = st.conflicts().map(|e| e.path.as_str()).collect();
        assert_eq!(conflicts, ["f.txt"]);

        let sides = conflict::read(&git(), p, "f.txt").await.unwrap();
        assert_eq!(sides.base.as_deref(), Some("base\n"));
        assert_eq!(sides.ours.as_deref(), Some("ours\n"));
        assert_eq!(sides.theirs.as_deref(), Some("theirs\n"));
        let chunks = conflict::parse_markers(&sides.merged);
        assert_eq!(conflict::count(&chunks), 1);
        let result = conflict::resolve(&chunks, &[conflict::Pick::OursThenTheirs]).unwrap();
        op(
            p,
            &Op::WriteResolved {
                path: "f.txt".into(),
                contents: result,
            },
        )
        .await
        .unwrap();
        op(p, &Op::Continue).await.unwrap();
        assert_eq!(state(p), InProgress::None);
        assert_eq!(
            std::fs::read_to_string(p.join("f.txt")).unwrap(),
            "ours\ntheirs\n"
        );

        // Abort leaves everything as it was.
        sh(p, &["checkout", "-q", "-b", "again", "HEAD~1"]).await;
        commit_file(p, "f.txt", "again\n", "Again").await;
        assert!(
            op(
                p,
                &Op::Merge {
                    target: "side".into(),
                    mode: MergeMode::FastForward,
                    message: None
                }
            )
            .await
            .is_err()
        );
        op(p, &Op::ResolveTheirs(vec!["f.txt".into()]))
            .await
            .unwrap();
        op(p, &Op::Abort).await.unwrap();
        assert_eq!(state(p), InProgress::None);
        assert_eq!(std::fs::read_to_string(p.join("f.txt")).unwrap(), "again\n");
    });
}

#[test]
fn rebase_cherry_pick_revert_and_reset() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        commit_file(p, "a.txt", "a\n", "A").await;
        sh(p, &["checkout", "-q", "-b", "topic"]).await;
        commit_file(p, "t.txt", "t\n", "T").await;
        sh(p, &["checkout", "-q", "main"]).await;
        commit_file(p, "m.txt", "m\n", "M").await;
        sh(p, &["checkout", "-q", "topic"]).await;
        op(
            p,
            &Op::Rebase {
                onto: "main".into(),
            },
        )
        .await
        .unwrap();
        let log = sh(p, &["log", "--format=%s"]).await;
        assert_eq!(log.lines().collect::<Vec<_>>(), ["T", "M", "A"]);

        sh(p, &["checkout", "-q", "main"]).await;
        let topic = sh(p, &["rev-parse", "topic"]).await;
        let id = thundergit_git::Oid::from_hex(topic.trim().as_bytes()).unwrap();
        op(
            p,
            &Op::CherryPick {
                commits: vec![id],
                no_commit: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(head_summary(p), "T");
        let head = sh(p, &["rev-parse", "HEAD"]).await;
        let head = thundergit_git::Oid::from_hex(head.trim().as_bytes()).unwrap();
        op(
            p,
            &Op::Revert {
                commits: vec![head],
                no_commit: false,
            },
        )
        .await
        .unwrap();
        assert!(head_summary(p).starts_with("Revert \"T\""));
        assert!(!p.join("t.txt").exists());

        op(
            p,
            &Op::Reset {
                target: "HEAD~2".into(),
                mode: ResetMode::Soft,
            },
        )
        .await
        .unwrap();
        assert_eq!(head_summary(p), "M");
        op(
            p,
            &Op::Reset {
                target: "HEAD".into(),
                mode: ResetMode::Hard,
            },
        )
        .await
        .unwrap();
        let st = status::read(&git(), p).await.unwrap();
        assert!(st.entries.is_empty(), "{st:?}");
    });
}

#[test]
fn interactive_rebase_without_an_editor() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        commit_file(p, "a.txt", "1\n", "Base").await;
        commit_file(p, "b.txt", "2\n", "Second").await;
        commit_file(p, "c.txt", "3\n", "Third").await;
        commit_file(p, "d.txt", "4\n", "Fourth").await;
        commit_file(p, "e.txt", "5\n", "Fifth").await;
        let repo = read::open(p).unwrap().to_thread_local();
        let mut rows = Vec::new();
        log::walk(
            &repo,
            &LogQuery::default(),
            &CancellationToken::new(),
            |page| {
                rows.extend(page.rows);
                true
            },
        )
        .unwrap();
        // Oldest first, without the base.
        let base = rows[4].id;
        let item = |n: usize, action, message: Option<&str>| TodoItem {
            action,
            id: rows[n].id,
            summary: rows[n].summary.clone(),
            message: message.map(str::to_owned),
        };
        // Reordered: Third before Second, Fourth squashed into Second, Fifth dropped,
        // Third reworded.
        let todo = vec![
            item(2, TodoAction::Reword, Some("Third, reworded")),
            item(3, TodoAction::Pick, None),
            item(1, TodoAction::Squash, Some("Second and fourth")),
            item(0, TodoAction::Drop, None),
        ];
        op(
            p,
            &Op::InteractiveRebase {
                base: Some(base),
                todo,
            },
        )
        .await
        .unwrap();
        assert_eq!(state(p), InProgress::None);
        let log = sh(p, &["log", "--format=%s"]).await;
        assert_eq!(
            log.lines().collect::<Vec<_>>(),
            ["Second and fourth", "Third, reworded", "Base"]
        );
        assert!(p.join("d.txt").exists() && !p.join("e.txt").exists());
    });
}

#[test]
fn stash_and_stage_by_line() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        commit_file(p, "f.txt", "one\ntwo\nthree\nfour\nfive\n", "Base").await;
        std::fs::write(p.join("f.txt"), "ONE\ntwo\nthree\nfour\nFIVE\nsix\n").unwrap();
        let target = DiffTarget::Unstaged {
            path: "f.txt".into(),
            untracked: false,
        };
        let options = DiffOptions {
            context: 0,
            ignore_whitespace: false,
        };
        let d = diff::read(&git(), p, &target, options).await.unwrap();
        assert_eq!(d.hunks.len(), 2);
        // Stage only the first hunk.
        let patch = diff::build_patch(&d, &diff::hunk_selection(&d, 0), false).unwrap();
        op(
            p,
            &Op::ApplyPatch {
                patch,
                cached: true,
                reverse: false,
            },
        )
        .await
        .unwrap();
        let staged = sh(p, &["diff", "--cached", "--no-color", "-U0"]).await;
        assert!(
            staged.contains("+ONE") && !staged.contains("FIVE"),
            "{staged}"
        );

        // From the second hunk, stage only the line `+six`.
        let d = diff::read(&git(), p, &target, options).await.unwrap();
        let hunk = &d.hunks[0];
        let six = hunk.lines.iter().position(|l| l.text == "six").unwrap();
        let patch = diff::build_patch(&d, &Selection::from([(0, six)]), false).unwrap();
        op(
            p,
            &Op::ApplyPatch {
                patch,
                cached: true,
                reverse: false,
            },
        )
        .await
        .unwrap();
        let index = sh(p, &["show", ":f.txt"]).await;
        assert_eq!(index, "ONE\ntwo\nthree\nfour\nfive\nsix\n");

        // Unstage the `+ONE` line again from the staged diff.
        let staged_target = DiffTarget::Staged {
            path: "f.txt".into(),
        };
        let d = diff::read(&git(), p, &staged_target, options)
            .await
            .unwrap();
        let first = &d.hunks[0];
        let lines: Selection = first
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.kind != diff::LineKind::Context)
            .map(|(i, _)| (0, i))
            .collect();
        let patch = diff::build_patch(&d, &lines, true).unwrap();
        op(
            p,
            &Op::ApplyPatch {
                patch,
                cached: true,
                reverse: true,
            },
        )
        .await
        .unwrap();
        let index = sh(p, &["show", ":f.txt"]).await;
        assert_eq!(index, "one\ntwo\nthree\nfour\nfive\nsix\n");

        // Discard the `FIVE` line from the working tree.
        let d = diff::read(&git(), p, &target, options).await.unwrap();
        let five = d
            .hunks
            .iter()
            .position(|h| h.lines.iter().any(|l| l.text == "FIVE"))
            .unwrap();
        let patch = diff::build_patch(&d, &diff::hunk_selection(&d, five), true).unwrap();
        op(
            p,
            &Op::ApplyPatch {
                patch,
                cached: false,
                reverse: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(p.join("f.txt")).unwrap(),
            "ONE\ntwo\nthree\nfour\nfive\nsix\n"
        );

        // Stash with untracked files, and back.
        std::fs::write(p.join("new.txt"), "n\n").unwrap();
        op(
            p,
            &Op::StashSave {
                message: "wip".into(),
                include_untracked: true,
                keep_index: false,
            },
        )
        .await
        .unwrap();
        assert!(!p.join("new.txt").exists());
        let stashes = read::stashes(&git(), p).await.unwrap();
        assert_eq!(stashes.len(), 1);
        assert!(stashes[0].message.contains("wip"));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        assert!(now.as_secs().abs_diff(stashes[0].time.unsigned_abs()) < 600);
        // A plain pop does not bring back what was staged: the index is HEAD again.
        op(
            p,
            &Op::StashApply {
                index: 0,
                pop: true,
            },
        )
        .await
        .unwrap();
        assert!(p.join("new.txt").exists());
        assert!(read::stashes(&git(), p).await.unwrap().is_empty());

        // An untracked file, diffed against nothing and staged by lines.
        let untracked = DiffTarget::Unstaged {
            path: "new.txt".into(),
            untracked: true,
        };
        let d = diff::read(&git(), p, &untracked, DiffOptions::default())
            .await
            .unwrap();
        assert!(d.new_file, "{d:?}");
        let patch = diff::build_patch(&d, &diff::hunk_selection(&d, 0), false).unwrap();
        op(
            p,
            &Op::ApplyPatch {
                patch,
                cached: true,
                reverse: false,
            },
        )
        .await
        .unwrap();
        let st = status::read(&git(), p).await.unwrap();
        let new = st.entries.iter().find(|e| e.path == "new.txt").unwrap();
        assert_eq!(new.staged, Some(ChangeKind::Added));

        // Ignore and discard.
        std::fs::write(p.join("junk.log"), "x").unwrap();
        op(p, &Op::Ignore("*.log".into())).await.unwrap();
        let st = status::read(&git(), p).await.unwrap();
        assert!(st.entries.iter().all(|e| e.path != "junk.log"));
        op(
            p,
            &Op::Discard {
                tracked: vec!["f.txt".into()],
                untracked: vec![".gitignore".into()],
            },
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(p.join("f.txt")).unwrap(),
            "one\ntwo\nthree\nfour\nfive\n"
        );
        assert!(!p.join(".gitignore").exists());
    });
}

#[test]
fn history_with_graph_details_and_search() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        commit_file(p, "a.txt", "a\n", "Root").await;
        sh(p, &["checkout", "-q", "-b", "side"]).await;
        commit_file(p, "s.txt", "s\n", "On side").await;
        sh(p, &["checkout", "-q", "main"]).await;
        commit_file(p, "a.txt", "a2\n", "On main").await;
        sh(p, &["merge", "-q", "--no-ff", "-m", "Merge side", "side"]).await;

        let repo = read::open(p).unwrap().to_thread_local();
        for order in [Order::Date, Order::Topo] {
            let mut rows = Vec::new();
            let mut graph = Vec::new();
            let query = LogQuery {
                all: true,
                remotes: true,
                order,
            };
            log::walk(&repo, &query, &CancellationToken::new(), |page| {
                rows.extend(page.rows);
                graph.extend(page.graph);
                true
            })
            .unwrap();
            assert_eq!(rows.len(), 4);
            assert_eq!(rows[0].summary, "Merge side");
            assert!(graph[0].merge);
            assert_eq!(graph.iter().map(|g| g.width).max(), Some(2));
            assert_eq!(rows[3].summary, "Root");
        }

        let head = repo.head_id().unwrap().detach();
        let c = read::commit(&repo, head).unwrap();
        let files = read::changed_files(&git(), p, head, c.parents.first().copied())
            .await
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "s.txt");
        assert_eq!(files[0].kind, ChangeKind::Added);

        let mut found = Vec::new();
        let query = log::SearchQuery {
            all: true,
            message: "side".into(),
            ..Default::default()
        };
        log::search(&git(), p, &query, &CancellationToken::new(), |page| {
            found.extend(page.rows);
        })
        .await
        .unwrap();
        assert_eq!(found.len(), 2);
        let mut found = Vec::new();
        let query = log::SearchQuery {
            content: "a2".into(),
            ..Default::default()
        };
        log::search(&git(), p, &query, &CancellationToken::new(), |page| {
            found.extend(page.rows);
        })
        .await
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].summary, "On main");
        let blame = thundergit_git::blame::read(&git(), p, "a.txt", None)
            .await
            .unwrap();
        assert_eq!(blame.len(), 1);
        assert_eq!(blame[0].summary, "On main");
    });
}

#[test]
fn a_search_ignores_capitals_and_accents() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        commit_file(p, "a.txt", "Migración (v1)\n", "Logística: patio").await;
        commit_file(p, "b.txt", "migracion (v1)\n", "logistica L2").await;
        commit_file(p, "c.txt", "migrac.on\n", "Other").await;
        let find = async |query: log::SearchQuery| {
            let mut found = Vec::new();
            log::search(&git(), p, &query, &CancellationToken::new(), |page| {
                found.extend(page.rows.into_iter().map(|r| r.summary));
            })
            .await
            .unwrap();
            found
        };
        for text in ["logistica", "LOGÍSTICA", "lógistica", "log.*ica"] {
            let message = text.to_owned();
            let found = find(log::SearchQuery {
                message,
                ..Default::default()
            });
            assert_eq!(found.await, ["logistica L2", "Logística: patio"], "{text}");
        }
        for text in ["migracion (V1)", "MIGRACIÓN (v1)"] {
            let content = text.to_owned();
            let found = find(log::SearchQuery {
                content,
                ..Default::default()
            });
            assert_eq!(found.await, ["logistica L2", "Logística: patio"], "{text}");
        }
        let content = "migrac.on".to_owned();
        let found = find(log::SearchQuery {
            content,
            ..Default::default()
        });
        assert_eq!(found.await, ["Other"]);
    });
}

#[test]
fn remotes_fetch_pull_push_and_clone() {
    runtime().block_on(async {
        let upstream = new_repo().await;
        let up = upstream.path();
        commit_file(up, "r.txt", "1\n", "Remote 1").await;
        let work = tempfile::tempdir().unwrap();
        let dest = work.path().join("clone");
        let url = up.display().to_string();
        let progress: thundergit_git::cli::OnProgress = Arc::new(|_| {});
        ops::clone(
            &git(),
            &ops::CloneOptions {
                url: url.clone(),
                dest: dest.clone(),
                branch: None,
                depth: 0,
                recursive: false,
            },
            Some(progress),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        for (k, v) in [
            ("user.name", "Tester"),
            ("user.email", "tester@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            sh(&dest, &["config", k, v]).await;
        }
        commit_file(up, "r.txt", "2\n", "Remote 2").await;
        op(
            &dest,
            &Op::Fetch {
                remote: None,
                prune: true,
            },
        )
        .await
        .unwrap();
        let st = status::read(&git(), &dest).await.unwrap();
        assert_eq!((st.ahead, st.behind), (0, 1));
        op(
            &dest,
            &Op::Pull {
                remote: None,
                branch: None,
                rebase: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(head_summary(&dest), "Remote 2");

        // Push a new branch with upstream.
        sh(&dest, &["checkout", "-q", "-b", "pushed"]).await;
        commit_file(&dest, "p.txt", "p\n", "Pushed").await;
        op(
            &dest,
            &Op::Push {
                remote: "origin".into(),
                refspecs: vec!["pushed".into()],
                set_upstream: true,
                tags: false,
                force_with_lease: false,
            },
        )
        .await
        .unwrap();
        let mut refs = read::refs(&read::open(&dest).unwrap().to_thread_local()).unwrap();
        read::tracking(&git(), &dest, &mut refs).await.unwrap();
        let pushed = refs.branches.iter().find(|b| b.name == "pushed").unwrap();
        assert_eq!(pushed.upstream.as_deref(), Some("origin/pushed"));
        assert_eq!(refs.remotes[0].name, "origin");
        assert!(sh(up, &["branch"]).await.contains("pushed"));

        op(
            &dest,
            &Op::AddRemote {
                name: "mirror".into(),
                url: url.clone(),
            },
        )
        .await
        .unwrap();
        op(
            &dest,
            &Op::RenameRemote {
                old: "mirror".into(),
                new: "copy".into(),
            },
        )
        .await
        .unwrap();
        let refs = read::refs(&read::open(&dest).unwrap().to_thread_local()).unwrap();
        assert!(refs.remotes.iter().any(|r| r.name == "copy"));
        op(&dest, &Op::RemoveRemote("copy".into())).await.unwrap();

        // A cancelled clone leaves nothing behind.
        let cancel = CancellationToken::new();
        cancel.cancel();
        let gone = work.path().join("cancelled");
        let result = ops::clone(
            &git(),
            &ops::CloneOptions {
                url,
                dest: gone.clone(),
                ..Default::default()
            },
            None,
            cancel,
        )
        .await;
        assert!(matches!(result, Err(GitError::Cancelled)));
        assert!(!gone.exists());
    });
}

#[test]
fn reading_a_diff_does_not_write_the_index() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        commit_file(p, "a.txt", "a\n", "First").await;
        // The same content with another date: what git would like to write down.
        tokio::time::sleep(Duration::from_millis(1100)).await;
        std::fs::write(p.join("a.txt"), "a\n").unwrap();
        let written = || {
            std::fs::metadata(p.join(".git/index"))
                .unwrap()
                .modified()
                .unwrap()
        };
        let before = written();
        let target = DiffTarget::Unstaged {
            path: "a.txt".into(),
            untracked: false,
        };
        let diff = diff::read(&git(), p, &target, DiffOptions::default())
            .await
            .unwrap();
        assert!(diff.is_empty());
        assert_eq!(written(), before);
    });
}

/// Another program has the index locked for a moment when the file is staged.
#[test]
fn staging_waits_for_a_short_lock() {
    let rt = runtime();
    let dir = rt.block_on(async {
        let dir = new_repo().await;
        commit_file(dir.path(), "a.txt", "a\n", "First").await;
        dir
    });
    let p = dir.path().to_owned();
    std::fs::write(p.join("a.txt"), "b\n").unwrap();
    let mut session = RepoSession::start(p.clone(), Arc::new(git()), rt.handle(), Arc::new(|| {}));
    let mut stage = |held: Duration| {
        let lock = p.join(".git/index.lock");
        std::fs::write(&lock, "").unwrap();
        session
            .link
            .send(RepoCmd::Run(Op::Stage(vec!["a.txt".into()])));
        let start = Instant::now();
        let mut done = None;
        let mut released = false;
        while done.is_none() {
            assert!(start.elapsed() < Duration::from_secs(20), "it never ended");
            // Only once: the next lock there is git's own.
            if !released && start.elapsed() > held {
                std::fs::remove_file(&lock).unwrap();
                released = true;
            }
            session.link.poll(Duration::from_millis(5), |e| {
                if let RepoEvt::OpDone(result) = &e.body {
                    done = Some(result.as_ref().map(drop).map_err(|f| f.index_locked));
                }
            });
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = std::fs::remove_file(&lock);
        done.unwrap()
    };
    assert_eq!(stage(Duration::from_millis(400)), Ok(()));
    // One that stays is told, to offer removing it.
    assert_eq!(stage(Duration::from_secs(60)), Err(true));
}

#[test]
fn staging_takes_the_paths_as_they_are_and_as_many_as_there_are() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        // Together they don't fit in a Windows command line.
        let names: Vec<String> = (0..300).map(|i| format!("{i:0120}.txt")).collect();
        for name in names
            .iter()
            .map(String::as_str)
            .chain(["[id].txt", "i.txt", "old.txt"])
        {
            std::fs::write(p.join(name), format!("{name}\n")).unwrap();
        }
        sh(p, &["add", "-A"]).await;
        sh(p, &["commit", "-qm", "First"]).await;
        for name in names
            .iter()
            .map(String::as_str)
            .chain(["[id].txt", "i.txt"])
        {
            std::fs::write(p.join(name), "changed\n").unwrap();
        }
        let staged = async || status::read(&git(), p).await.unwrap().staged().count();
        op(p, &Op::Stage(vec!["[id].txt".into()])).await.unwrap();
        assert_eq!(staged().await, 1);
        op(p, &Op::Stage(names.clone())).await.unwrap();
        assert_eq!(staged().await, 301);
        op(p, &Op::Unstage(names.clone())).await.unwrap();
        assert_eq!(staged().await, 1);
        let discard = |tracked: Vec<String>, untracked| Op::Discard { tracked, untracked };
        op(p, &discard(names.clone(), Vec::new())).await.unwrap();
        assert_eq!(status::read(&git(), p).await.unwrap().entries.len(), 2);
        let new: Vec<String> = names.iter().map(|n| format!("new{n}")).collect();
        for name in &new {
            std::fs::write(p.join(name), "new\n").unwrap();
        }
        op(p, &discard(Vec::new(), new)).await.unwrap();
        assert_eq!(status::read(&git(), p).await.unwrap().entries.len(), 2);
        // Both halves of a renamed file.
        op(p, &Op::UnstageAll).await.unwrap();
        sh(p, &["mv", "old.txt", "renamed.txt"]).await;
        assert_eq!(staged().await, 1);
        let both = vec!["renamed.txt".into(), "old.txt".into()];
        op(p, &Op::Unstage(both)).await.unwrap();
        assert_eq!(staged().await, 0);
    });
}

#[test]
fn a_file_with_only_other_line_endings_is_not_a_change() {
    use thundergit_git::status::Compared;
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        sh(p, &["config", "core.autocrlf", "true"]).await;
        for name in ["back.txt", "both.txt", "real ñ.txt"] {
            commit_file(p, name, "a\r\nb\r\n", name).await;
        }
        std::fs::write(p.join("both.txt"), "staged\r\n").unwrap();
        sh(p, &["add", "both.txt"]).await;
        std::fs::write(p.join("both.txt"), "staged\n").unwrap();
        std::fs::write(p.join("back.txt"), "a\nb\n").unwrap();
        std::fs::write(p.join("real ñ.txt"), "a\nc\n").unwrap();

        let unstaged = |st: &status::Status| -> Vec<String> {
            st.unstaged().map(|e| e.path.clone()).collect()
        };
        let st = status::read(&git(), p).await.unwrap();
        assert_eq!(unstaged(&st), ["back.txt", "both.txt", "real ñ.txt"]);
        let mut compared = Compared::default();
        assert!(status::settle(&git(), p, &st, &mut compared).await.unwrap());
        let st = status::read(&git(), p).await.unwrap();
        assert_eq!(unstaged(&st), ["real ñ.txt"]);
        // Nothing was staged or lost, on disk or in the index.
        let staged: Vec<_> = st.staged().map(|e| e.path.as_str()).collect();
        assert_eq!(staged, ["both.txt"]);
        assert_eq!(sh(p, &["show", ":both.txt"]).await, "staged\n");
        assert_eq!(std::fs::read(p.join("back.txt")).unwrap(), b"a\nb\n");
        assert!(!status::settle(&git(), p, &st, &mut compared).await.unwrap());
        // The same size as before, but another content.
        std::fs::write(p.join("real ñ.txt"), "a\nb\n").unwrap();
        let st = status::read(&git(), p).await.unwrap();
        assert!(status::settle(&git(), p, &st, &mut compared).await.unwrap());
        assert!(unstaged(&status::read(&git(), p).await.unwrap()).is_empty());
    });
}

/// The session as the window uses it: commands in, events out, never blocking.
#[test]
fn a_session_refreshes_by_itself() {
    let rt = runtime();
    let dir = rt.block_on(async {
        let dir = new_repo().await;
        commit_file(dir.path(), "a.txt", "a\n", "First").await;
        dir
    });
    let p = dir.path().to_owned();
    let mut session = RepoSession::start(p.clone(), Arc::new(git()), rt.handle(), Arc::new(|| {}));
    let wait_for = |session: &mut RepoSession, what: &dyn Fn(&RepoEvt) -> bool| {
        let limit = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < limit, "the session never answered");
            let mut found = false;
            let state = session
                .link
                .poll(Duration::from_millis(5), |e| found |= what(&e.body));
            assert_ne!(state, Poll::Closed);
            if found {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait_for(
        &mut session,
        &|e| matches!(e, RepoEvt::Info(i) if i.head.branch.as_deref() == Some("main")),
    );
    session.link.send(RepoCmd::Log(LogQuery::default()));
    wait_for(
        &mut session,
        &|e| matches!(e, RepoEvt::Log(page) if page.done && page.rows.len() == 1),
    );

    // A file written from outside shows up without asking.
    std::fs::write(p.join("outside.txt"), "x").unwrap();
    wait_for(
        &mut session,
        &|e| matches!(e, RepoEvt::Status(s) if s.entries.iter().any(|e| e.path == "outside.txt")),
    );
    session
        .link
        .send(RepoCmd::Run(Op::Stage(vec!["outside.txt".into()])));
    wait_for(&mut session, &|e| matches!(e, RepoEvt::OpDone(Ok(_))));
    session.link.send(RepoCmd::Run(Op::Commit {
        message: "From the session".into(),
        amend: false,
        sign: false,
        author: None,
    }));
    wait_for(&mut session, &|e| matches!(e, RepoEvt::OpDone(Ok(_))));
    // A file that goes back to what it was, with other line endings, stops being a change.
    std::fs::write(p.join(".gitattributes"), "a.txt text\n").unwrap();
    std::fs::write(p.join("a.txt"), "changed\n").unwrap();
    let listed = |s: &status::Status| s.entries.iter().any(|e| e.path == "a.txt");
    wait_for(
        &mut session,
        &|e| matches!(e, RepoEvt::Status(s) if listed(s)),
    );
    std::fs::write(p.join("a.txt"), "a\r\n").unwrap();
    wait_for(
        &mut session,
        &|e| matches!(e, RepoEvt::Status(s) if !listed(s)),
    );
    // A failure carries git's own words.
    session
        .link
        .send(RepoCmd::Run(Op::Checkout("does-not-exist".into())));
    wait_for(
        &mut session,
        &|e| matches!(e, RepoEvt::OpDone(Err(f)) if f.output.contains("does-not-exist")),
    );
    drop(session);
}

#[test]
fn patch_files_and_submodules() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        commit_file(p, "a.txt", "one\n", "First").await;
        commit_file(p, "a.txt", "one\ntwo\n", "Second").await;
        let patches = tempfile::tempdir().unwrap();
        let file = patches.path().join("second.patch");
        op(
            p,
            &Op::FormatPatch {
                rev: "HEAD".into(),
                output: patches.path().to_owned(),
            },
        )
        .await
        .unwrap();
        let made = std::fs::read_dir(patches.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        std::fs::rename(made, &file).unwrap();
        op(
            p,
            &Op::Reset {
                target: "HEAD~1".into(),
                mode: ResetMode::Hard,
            },
        )
        .await
        .unwrap();

        // Into the working tree only.
        op(
            p,
            &Op::ApplyPatchFile {
                file: file.clone(),
                mode: ops::PatchMode::WorkingTree,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(p.join("a.txt")).unwrap(),
            "one\ntwo\n"
        );
        let st = status::read(&git(), p).await.unwrap();
        assert!(st.staged().next().is_none());
        sh(p, &["checkout", "--", "a.txt"]).await;

        // Staged.
        op(
            p,
            &Op::ApplyPatchFile {
                file: file.clone(),
                mode: ops::PatchMode::Index,
            },
        )
        .await
        .unwrap();
        let st = status::read(&git(), p).await.unwrap();
        assert_eq!(st.staged().count(), 1);
        sh(p, &["reset", "-q", "--hard"]).await;

        // Committed with its message.
        op(
            p,
            &Op::ApplyPatchFile {
                file,
                mode: ops::PatchMode::Commit,
            },
        )
        .await
        .unwrap();
        assert_eq!(head_summary(p).trim(), "Second");

        // A submodule from another local repository, then removed.
        let other = new_repo().await;
        commit_file(other.path(), "lib.txt", "lib\n", "Lib").await;
        let url = other.path().display().to_string().replace('\\', "/");
        let added = git()
            .ok(
                p,
                Call::new([
                    "-c",
                    "protocol.file.allow=always",
                    "submodule",
                    "add",
                    "-q",
                    url.as_str(),
                    "vendor/lib",
                ]),
            )
            .await;
        added.unwrap();
        assert!(p.join("vendor/lib/lib.txt").is_file());
        sh(p, &["commit", "-q", "-m", "Add lib"]).await;
        op(p, &Op::SubmoduleRemove("vendor/lib".into()))
            .await
            .unwrap();
        assert!(!p.join("vendor/lib").exists());
        assert!(!p.join(".git/modules/vendor/lib").exists());
        let gitmodules = std::fs::read_to_string(p.join(".gitmodules")).unwrap_or_default();
        assert!(!gitmodules.contains("vendor/lib"));
    });
}

/// A repository cloned or created inside another one's working tree (not a submodule) is not a
/// change of the outer one: git reports only its folder, which can't be shown or staged.
#[test]
fn a_nested_repository_is_not_listed_as_a_change() {
    runtime().block_on(async {
        let dir = new_repo().await;
        let p = dir.path();
        commit_file(p, "a.txt", "a\n", "First").await;
        let inner = p.join("inner");
        std::fs::create_dir(&inner).unwrap();
        sh(&inner, &["init", "-q", "--initial-branch=main"]).await;
        std::fs::write(inner.join("notes.txt"), "x\n").unwrap();
        std::fs::write(p.join("fresh.txt"), "new\n").unwrap();
        let st = status::read(&git(), p).await.unwrap();
        let paths: Vec<_> = st.unstaged().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["fresh.txt"]);
    });
}
