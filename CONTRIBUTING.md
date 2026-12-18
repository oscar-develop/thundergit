# Contributing to ThunderGit

Thanks for helping. Bug reports, ideas and pull requests are all welcome.

- **Bugs and ideas:** open an [issue](https://github.com/oscar-develop/thundergit/issues/new/choose). For a bug, say your
  operating system, your git version (`git --version`) and what you did; a screenshot and the copied git output help.
- **Security problems:** please don't open a public issue. See [SECURITY.md](SECURITY.md).
- **Pull requests:** for anything bigger than a small fix, open an issue first so we can agree on the approach.
  Keep each pull request to one change.

The main requirement of ThunderGit is that the window never waits: every git call and every read runs off the window's
thread, and a history of a hundred thousand commits or a working tree of a hundred thousand files must still scroll at
60 fps. Changes that touch the history, the lists or the messaging between the window and the repository session should
say how they were measured. Why the engine is built the way it is: [docs/DECISIONS.md](docs/DECISIONS.md).

## Layout

| Folder | What it has |
|---|---|
| `app/` | The window: shell, repository browser, repository views, dialogs, settings, widgets |
| `crates/core` | Settings, repository list, storage thread, keyring, interface texts type, the window ↔ worker link |
| `crates/git` | The engine: gix reads, async git command line, status, diff, graph lanes, blame, conflicts, askpass, watcher |
| `assets/brand` | Logo and icons (`node make-icons.cjs` regenerates them) |
| `packaging/windows` | Inno Setup installer, WiX MSI and `package.ps1` |
| `dev/` | `make-repos.ps1`: repositories to try things on |

## Building

```powershell
cargo run --release
```

Rust 1.96 or later and git on the `PATH` (or set in Settings › Git).

Command-line options for development:

| Option | What it does |
|---|---|
| `<repository>…` or `--open <repository>` | Open these repositories in tabs |
| `--view status\|history\|search` | The view of the active repository |
| `--config-dir <folder>` | Use another settings folder |
| `--gallery` | Open the gallery of interface pieces (icons, palette, labels, graph, diff) |
| `--screenshot <png>` | Save a screenshot and exit. Accepts `--click x,y`, `--double-click x,y`, `--right-click x,y`, `--drag x,y,x,y`, `--type text`, `--enter`, `--key ctrl+enter` and `--wait` before it, and `--window 1580x980` to set the window size |

## Repositories to try things on

```powershell
powershell -ExecutionPolicy Bypass -File dev\make-repos.ps1
```

creates in `dev\repos` (ignored by git): `history` (branches, merges, tags, a stash and changes of every kind),
`conflict` (a merge stopped on two conflicts), `with-submodule` and `large` (`-Files 100000` for a bigger one).

## Checks

Every pull request must pass these:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`unwrap`, `expect` and `panic!` are clippy errors outside tests, and `unsafe` is forbidden. The engine tests create
repositories in temporary folders and need git; the interface tests (egui_kittest) drive the real window: open a
repository, commit, create a branch and switch, merge with a conflict and resolve it, and the settings from the status
bar.

Benchmarks (a 20,000-commit history with merges and a 20,000-file working tree, built on the fly):

```powershell
cargo bench -p thundergit-git --bench engine
```

## Style

Code, comments, documentation and commit messages in English. Errors from git are shown with git's own output, never
as a panic. New interface texts go in `app/src/i18n.rs` in Spanish, Catalan and English.
