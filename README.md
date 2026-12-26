<p align="center">
  <img alt="ThunderGit logo" src="docs/readme/icon.png" width="112">
</p>

<h1 align="center">ThunderGit</h1>

<p align="center">
  <b>A native Git client that never freezes.</b><br>
  Everything you do in SourceTree, laid out the same way, in a small app that stays at 60 fps on big repositories.<br>
  Written from scratch in Rust. No browser inside, no account, no telemetry.
</p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>0.2 s</h3>from launch to a usable window<br><sub>about 100 MB of memory at rest</sub></td>
    <td align="center" width="25%"><h3>1.5 ms</h3>to the first page of a 20,000-commit history<br><sub>with its graph</sub></td>
    <td align="center" width="25%"><h3>1.9 ms</h3>to lay out the graph of the whole history<br><sub>20,000 commits with merges</sub></td>
    <td align="center" width="25%"><h3>0.15 s</h3>for the status of 100,000 files<br><sub>55 ms for 20,000</sub></td>
  </tr>
</table>

<p align="center">
  <a href="https://github.com/oscar-develop/thundergit/releases/latest"><img alt="Latest version" src="https://img.shields.io/github/v/release/oscar-develop/thundergit?label=download&labelColor=232326&color=FFC107"></a>
  <img alt="Windows, Linux and macOS, x64 and ARM64" src="https://img.shields.io/badge/Windows_%7C_Linux_%7C_macOS-x64_%7C_ARM64-3d3d44?labelColor=232326">
  <a href="#license"><img alt="MIT or Apache-2.0 license" src="https://img.shields.io/badge/license-MIT_or_Apache--2.0-3d3d44?labelColor=232326"></a>
</p>

<p align="center">
  <a href="https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-Setup-x64.exe"><img alt="Download for Windows" src="https://img.shields.io/badge/Download_for_Windows-FFC107?style=for-the-badge&logo=windows11&logoColor=black"></a>
  <a href="#download"><img alt="Linux, macOS and the other Windows formats" src="https://img.shields.io/badge/Linux_%C2%B7_macOS_%C2%B7_More-232326?style=for-the-badge"></a>
  <br>
  <a href="https://thundercode.es/thundergit"><img alt="Website" src="https://img.shields.io/badge/thundercode.es%2Fthundergit-232326?style=flat-square&logo=googlechrome&logoColor=white"></a>
</p>

> [!IMPORTANT]
> **Get ThunderGit only from this repository's [Releases](https://github.com/oscar-develop/thundergit/releases) or from
> [thundercode.es/thundergit](https://thundercode.es/thundergit) (which links here).** Nobody from ThunderGit will ever ask
> you to paste a command into PowerShell or the Run box to install or fix it.

<table>
  <tr>
    <td width="33%" valign="top">
      <b>Never waits on git</b><br>
      Every git command runs off the window's thread, with its progress in the status bar and a Cancel
      button. A slow remote, a huge history or a working tree of a hundred thousand files can't freeze it.
    </td>
    <td width="33%" valign="top">
      <b>The git you already have</b><br>
      Reads are done in process with gix; every change runs your own <code>git</code>, so hooks, signing,
      credential helpers, LFS and your config behave exactly as in a terminal. Errors show git's real output.
    </td>
    <td width="33%" valign="top">
      <b>Careful with your work</b><br>
      Force push is always <i>with lease</i> and, like a hard reset, asks for a second click.
      Hooks always run. No passwords stored by ThunderGit: git's credential helper and the system keyring.
    </td>
  </tr>
</table>

<img alt="ThunderGit showing a repository's history: the graph with three branches, a merge and tags, and below it the selected commit with its diff" src="docs/readme/thundergit-graph.png" width="100%">

<sub>The interface is in English, Spanish and Catalan. It starts in your system language; you can change it in Settings.</sub>

## What it does

**Repositories.** A browser of your repositories grouped in folders you arrange by dragging, with their branch,
ahead/behind and whether they have changes; search; clone (URL, folder, name, branch, depth, submodules, with progress and cancel); add an existing one
by picking it or dropping its folder on the window; scan a folder for repositories; create a new one. Open repositories
are tabs, and they come back when you start ThunderGit again.

**History.** The commit graph with branch, remote and tag labels, date, author and hash, in resizable columns; all
branches or the current one, date or topological order, remote branches on or off, a filter by message, author or hash.
Select a commit to see its details, files and diffs. Its menu: checkout, new branch or tag here, merge, rebase,
interactive rebase from here, cherry-pick, revert, reset (soft, mixed, hard), compare with the working copy, copy the
hash or message, save as a patch, export as a zip. From a filter or a search, a commit can be shown in the full tree.

**Statistics.** Commits by day of the month or month of the year, by weekday and by hour; and who made them: how many,
their first and their last. For every branch or the current one, for everyone or one person.

**File status.** Staged and unstaged files, as a list or a tree, with the diff of the one selected. Stage, unstage or
discard whole files, hunks or single lines (click, Shift+click for a range). Ignore a file, pattern or folder, here or
only on this machine; stop tracking it; open it in your editor or its folder. The open diff follows what you save in your
editor. The commit area counts the summary's
characters and has the recent messages, another author, amend, push afterwards and signing.

<img alt="The file status of a repository: staged and unstaged files, and the diff of README.md with the changed words marked" src="docs/readme/thundergit-status.png" width="100%">

**Diffs.** Unified or side by side, with syntax highlighting and the changed words marked; ignore whitespace, more or
less context; images before and after; binaries named, and very large diffs cut with a notice.

**Branches, merges and rebases.** Create, rename, delete, check out (double click), track a remote branch, push. Merge
with fast-forward, always a merge commit, fast-forward only or squash. Rebase onto a branch or commit, and an
interactive rebase you arrange by dragging: pick, reword, edit, squash, fixup or drop, with the new messages written in
the dialog. Cherry-pick, revert and reset. While a merge, rebase, cherry-pick or revert is halfway, a banner offers
Continue, Skip and Abort.

**Conflicts.** A three-way editor: each conflicting region with ours, theirs and (if you want) the base; take one,
both in either order or the base; edit the result by hand; save and mark resolved. Or resolve the whole file with ours
or theirs, or open your merge tool.

<img alt="The conflict editor during a merge: the region in conflict with our version and theirs, and the result below" src="docs/readme/thundergit-conflict.png" width="100%">

**GitHub and GitLab.** Add your accounts on github.com, gitlab.com, GitHub Enterprise or a GitLab of your own with a
personal access token (ThunderGit opens the page that creates it, with the scopes already ticked). The Remote tab of the
repository browser lists their repositories to clone them with HTTPS or SSH, and creates new ones. Any branch can open
its pull request (merge request on GitLab) in the browser, and every remote and submodule its page. When git asks for
the password of one of those servers, the account answers.

**SSH keys.** Settings › SSH keys lists the keys in your `.ssh` folder with their fingerprints; creates new ones
(ED25519 or RSA 4096, with a passphrase if you want); copies the public key, uploads it to your GitHub or GitLab account
in one click, tests the connection (`ssh -T`) and chooses which key git uses.

<img alt="Settings, SSH keys: a key with its fingerprint and the buttons to copy it, use it with git, test the connection and add it to an account" src="docs/readme/thundergit-accounts.png" width="100%">

**And also.** Stashes (save with or without untracked files, apply, pop, drop, see their changes); tags (lightweight or
annotated, pushed or not); remotes (add, edit, remove, fetch with prune, open on the web); pull with merge or rebase;
push several branches at once; submodules (add, update, sync, remove, open in a tab); apply patches (to the files, staged,
or committed with `git am`); Git LFS (track, pull) and git-flow (init, start and finish features, releases and hotfixes);
blame and the history of a file; a search of the whole history by message, author, content (`-S`/`-G`), path or hash;
automatic fetch; repository settings (remotes, identity, local ignores, the config file itself); the Terminal button
opens Git Bash (or Windows Terminal, PowerShell, cmd), Explorer the repository's folder; your own actions with the
selected commit, file and branch; dark and light themes; keyboard shortcuts (F1 lists them); a Help
section that explains every feature, with a search.

## Download

**Windows 10 and 11:**

| | x64 | ARM64 |
|---|---|---|
| Installer, per user, no administrator rights | [ThunderGit-Setup-x64.exe](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-Setup-x64.exe) | [ThunderGit-Setup-arm64.exe](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-Setup-arm64.exe) |
| MSI, for the whole machine (GPO, Intune) | [ThunderGit-x64.msi](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-x64.msi) | [ThunderGit-arm64.msi](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-arm64.msi) |
| Portable ZIP, settings next to the executable | [ThunderGit-portable-x64.zip](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-portable-x64.zip) | [ThunderGit-portable-arm64.zip](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-portable-arm64.zip) |

**Linux** (x64 and ARM64, any distribution with glibc 2.35 or newer: Ubuntu 22.04, Debian 12, Fedora 36…):

| | x64 | ARM64 |
|---|---|---|
| AppImage, one file for any distribution | [ThunderGit-linux-x64.AppImage](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-linux-x64.AppImage) | [ThunderGit-linux-arm64.AppImage](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-linux-arm64.AppImage) |
| .deb, for Debian, Ubuntu and Mint | [ThunderGit-linux-x64.deb](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-linux-x64.deb) | [ThunderGit-linux-arm64.deb](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-linux-arm64.deb) |
| .tar.gz, just the executable | [ThunderGit-linux-x64.tar.gz](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-linux-x64.tar.gz) | [ThunderGit-linux-arm64.tar.gz](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-linux-arm64.tar.gz) |

Make the AppImage executable (file properties, or `chmod +x`) and open it; install the .deb with your software center or
`sudo apt install ./ThunderGit-linux-x64.deb`. Saving passwords needs a secret service (GNOME Keyring, KWallet) and the file
dialogs need `zenity` or the `xdg-desktop-portal` of your desktop; GNOME and KDE bring both. On WSL, `sudo apt install zenity`.

**macOS (beta)** 11 or newer, Apple Silicon and Intel: [ThunderGit-macos-universal.dmg](https://github.com/oscar-develop/thundergit/releases/latest/download/ThunderGit-macos-universal.dmg). Drag ThunderGit to Applications, and install git if you don't have it.
It is not notarized by Apple yet, so the first time macOS refuses to open it: go to **System Settings › Privacy & Security**
and choose **Open Anyway**.

The macOS version is in testing: GitHub builds it, but nobody has tried it by hand on a Mac yet. The Linux version has had
much less use than the Windows one, and its ARM64 build has not been tried on a real machine. Please
[report](https://github.com/oscar-develop/thundergit/issues/new/choose) anything odd.

**Update now** also works there: the .deb is installed with `apt`, which asks for your password in a window or in a terminal,
and the AppImage and the macOS app are replaced where they are. With the .tar.gz the download page is opened. On WSL, links
open in the browser of Windows (or in the one of `$BROWSER`), and the first time a password is saved the system asks you to
choose one for its keyring; it asks for it again after WSL restarts.

ThunderGit needs git: [Git for Windows](https://git-scm.com/download/win), your distribution's `git` package or, on macOS,
`xcode-select --install`. If it can't find git, the status bar says so and
links to the download; another git can be chosen in Settings › Git.

## How fast

Measured on one Windows 11 PC with the release build (`cargo bench -p thundergit-git --bench engine` builds the
repositories it measures, so you can repeat it):

| | |
|---|---|
| Launch to a usable window | 0.2 s |
| First page of a 20,000-commit history, with the graph | 1.5 ms |
| The whole 20,000-commit history, by date / topological | 43 ms / 50 ms |
| Graph lanes of the whole 20,000-commit history | 1.9 ms |
| Status of a working tree of 20,000 files | 55 ms |
| Status of a working tree of 100,000 files, 300 changed | 150 ms |
| Memory at rest with a repository open | about 100 MB |

Lists and the history are drawn row by row, only the rows on screen, so their size doesn't change the cost of a frame.

## Credentials

ThunderGit never stores passwords of its own. git's credential helper (Git Credential Manager comes with Git for
Windows) does its job as usual. When git or ssh need to ask you something (a user name, a token, an SSH key's
passphrase), ThunderGit shows the question in its own dialog; it can remember the answer, only if you tick the box, in
the system keyring (Windows Credential Manager, macOS Keychain, Secret Service on Linux). The tokens of your GitHub and GitLab accounts are kept there too, and nowhere else.
Details in [SECURITY.md](SECURITY.md).

## Build from source

```powershell
git clone https://github.com/oscar-develop/thundergit
cd thundergit
cargo run --release
```

Rust 1.96 or later. More in [CONTRIBUTING.md](CONTRIBUTING.md); the reasons behind the design in
[docs/DECISIONS.md](docs/DECISIONS.md).

## License

ThunderGit is dual-licensed under the [MIT](LICENSE-MIT) and [Apache 2.0](LICENSE-APACHE) licenses, at your choice.
