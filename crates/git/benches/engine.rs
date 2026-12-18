//! Benchmarks of the engine paths that decide how fast the UI feels: the first page of the
//! history with its graph, the whole history, and the status of a large working tree.
//!
//! The repositories are generated once with `git fast-import`, so the benches need only `git`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use criterion::{Criterion, criterion_group, criterion_main};
use thundergit_git::graph::GraphBuilder;
use thundergit_git::log::{self, LogQuery, Order};
use thundergit_git::{Git, read, status};
use tokio_util::sync::CancellationToken;

const COMMITS: usize = 20_000;
const FILES: usize = 20_000;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git runs")
        .success();
    assert!(ok, "git {args:?}");
}

/// A history with a merge every 50 commits, imported in one go.
fn history_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    git(p, &["init", "-q", "--initial-branch=main"]);
    let mut stream = String::new();
    let mut mark = 0usize;
    let mut side_tip = 0usize;
    for i in 0..COMMITS {
        mark += 1;
        let branch = if i % 50 > 40 { "side" } else { "main" };
        let when = 1_600_000_000 + i * 60;
        let _ = write!(
            stream,
            "commit refs/heads/{branch}\nmark :{mark}\ncommitter Bench <bench@example.com> {when} +0000\ndata 12\ncommit {i:05}\n"
        );
        if i == 0 {
        } else if branch == "side" && side_tip == 0 {
            let _ = writeln!(stream, "from :{}", mark - 1);
        } else if branch == "main" && side_tip != 0 {
            let _ = writeln!(stream, "from :{}\nmerge :{side_tip}", main_parent(mark));
            side_tip = 0;
        }
        let _ = write!(
            stream,
            "M 644 inline file{}.txt\ndata 2\n{}\n\n",
            i % 100,
            i % 10
        );
        if branch == "side" {
            side_tip = mark;
        }
    }
    let mut child = Command::new("git")
        .args(["fast-import", "--quiet", "--force"])
        .current_dir(p)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stream.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    git(p, &["checkout", "-q", "-f", "main"]);
    git(p, &["commit-graph", "write", "--reachable"]);
    dir
}

/// The last commit made on main before the current side run started.
fn main_parent(mark: usize) -> usize {
    // Side runs are 9 commits long (i % 50 in 41..=49), so main's previous commit is 10 back.
    mark - 10
}

/// A working tree with many files, a few of them modified and some untracked.
fn status_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    git(p, &["init", "-q", "--initial-branch=main"]);
    for i in 0..FILES {
        let folder = p.join(format!("d{}", i % 200));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("f{i}.txt")), format!("{i}\n")).unwrap();
    }
    git(p, &["add", "-A"]);
    git(
        p,
        &[
            "-c",
            "user.name=Bench",
            "-c",
            "user.email=bench@example.com",
            "commit",
            "-q",
            "-m",
            "Files",
        ],
    );
    for i in (0..FILES).step_by(500) {
        let file = p.join(format!("d{}", i % 200)).join(format!("f{i}.txt"));
        std::fs::write(file, "changed\n").unwrap();
        std::fs::write(p.join(format!("new{i}.txt")), "new\n").unwrap();
    }
    dir
}

fn benches(c: &mut Criterion) {
    let history = history_repo();
    let repo = read::open(history.path()).unwrap().to_thread_local();
    let query = LogQuery {
        all: true,
        remotes: true,
        order: Order::Date,
    };
    let cancel = CancellationToken::new();

    c.bench_function("log: first page with graph", |b| {
        b.iter(|| {
            let mut rows = 0;
            log::walk(&repo, &query, &cancel, |page| {
                rows += page.rows.len();
                false
            })
            .unwrap();
            rows
        });
    });

    let mut group = c.benchmark_group("log");
    group.sample_size(10);
    for order in [Order::Date, Order::Topo] {
        let query = LogQuery { order, ..query };
        group.bench_function(format!("whole history, {order:?}"), |b| {
            b.iter(|| {
                let mut rows = 0;
                log::walk(&repo, &query, &cancel, |page| {
                    rows += page.rows.len();
                    true
                })
                .unwrap();
                assert_eq!(rows, COMMITS);
            });
        });
    }
    group.finish();

    // The graph alone, from ids already in memory.
    let mut ids = Vec::new();
    log::walk(&repo, &query, &cancel, |page| {
        ids.extend(page.rows.into_iter().map(|r| (r.id, r.parents)));
        true
    })
    .unwrap();
    c.bench_function("graph: lanes for the whole history", |b| {
        b.iter(|| {
            let mut graph = GraphBuilder::default();
            ids.iter()
                .map(|(id, parents)| graph.push(*id, parents).width)
                .max()
        });
    });

    let tree = status_repo();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let git = Git::new("git");
    let mut group = c.benchmark_group("status");
    group.sample_size(10);
    group.bench_function(format!("{FILES} files"), |b| {
        b.iter(|| {
            let st = runtime.block_on(status::read(&git, tree.path())).unwrap();
            assert!(st.entries.len() >= FILES / 250);
        });
    });
    group.finish();
}

criterion_group!(engine, benches);
criterion_main!(engine);
