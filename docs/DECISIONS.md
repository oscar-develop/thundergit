# Design decisions

Choices that were not obvious, with the reason for each. When one changes, update its entry instead of adding a new
one that contradicts it.

## Engine

**gix reads, the `git` command line writes.** History, refs, commit details and blobs are read with gix, in process,
which is what makes the first rows of a 20,000-commit history arrive in about 1.5 ms. Everything that changes the
repository (commit, merge, rebase, push, stash…) runs the user's own `git` executable: hooks, signing, credential
helpers, LFS filters, `includeIf` configuration and every other piece of the user's setup then behave exactly as they
do in a terminal, and nothing can corrupt a repository because two implementations disagree.

**Status, ahead/behind, diffs and blame also come from the command line.** `git status --porcelain=v2` honours the
fsmonitor, untracked cache, sparse checkout and submodule settings, and it is already fast (55 ms for 20,000 files);
re-implementing it would add risk for no gain. The same applies to `git diff` (rename detection, `diff.*`
configuration, textconv) and `git blame`.

**A file that only changed its line endings is not listed, and its index entry is written again.** With
`core.autocrlf`, git gives a file as changed if its size is another one, even when its content for git is the same: an
empty diff, nothing to commit, and still "your local changes would be overwritten" on a checkout. Hiding it would hide
the reason of that error, so the entry is replaced with the same content and git then sees it clean. It is the only
write that nobody asks for: it doesn't touch the file, stages nothing and is skipped during an operation or a rebase.

**gix is reopened for every read.** A `gix::Repository` caches the ref and object state it saw when it was opened. The
session reopens it per request (a few hundred microseconds) so that a read after a write, or after a change made
outside ThunderGit, never sees stale data.

**Date order follows commit time; topological order is gix's.** "By date" sorts by committer time, newest first, the
same as SourceTree's default. "Topological" keeps every parent below its children.

**The graph does not compact lanes.** A lane freed by a merge is reused by the next branch that needs one, but lanes are
never shifted left to close gaps: shifting would make long diagonal lines and change the position of rows already on
screen while the history is still arriving.

**The search results have no graph.** They are a filtered set of commits; drawing lanes between commits that are not
adjacent in the history would be misleading.

**One write queue per repository.** Operations of a tab run one after another in the order asked; reads keep going
meanwhile. A new request of the same kind of read (log, search, details, diff, blame) cancels the previous one.

**Every git call gets `GIT_TERMINAL_PROMPT=0`, `GIT_EDITOR=true`, `core.quotepath=false` and `color.ui=false`.** git
never waits on a console nobody can see, merges and reverts take their default message, and paths come back as UTF-8.
On Windows the process is created with `CREATE_NO_WINDOW`.

## Credentials

**ThunderGit stores no passwords of its own.** git's credential helper (Git Credential Manager on Windows) is used as
configured. When git or ssh need to ask something, `GIT_ASKPASS` and `SSH_ASKPASS` point to ThunderGit's own executable,
which forwards the question over a local TCP connection (127.0.0.1, random port, one-time token) to the window, where a
dialog asks the user. Only when the user ticks "remember" is the answer saved, in the system keyring (Windows Credential
Manager), keyed by git's question. A saved answer is given at most once every 90 seconds: if git asks again right away,
the saved one was wrong and the user is asked.

**TCP rather than a named pipe.** It works the same on every platform and needs no `unsafe`; the token keeps other local
programs from answering.

## Operations

**The interactive rebase writes its own to-do list.** `GIT_SEQUENCE_EDITOR` points to ThunderGit's executable with
`--sequence-editor <file>`, which copies the list the user arranged over git's. New messages for reword and squash are
applied with `exec git commit --amend -F <file>` lines after the commit, so git never opens an editor.

**Discard restores from the index.** Discarding a file in the unstaged list throws away only what is not staged; the
Discard dialog of the toolbar unstages the chosen files first, so they go back to HEAD. Untracked files are deleted
(with a confirmation that says so).

**A plain stash pop does not restore what was staged.** That is git's default (`--index` is not passed), and it never
fails because of the index.

**Patches without context lines are applied with `--unidiff-zero`.** Staging single lines out of a diff read with zero
context needs it; with context it is not passed.

**Dangerous operations go through confirmations.** Force push is always `--force-with-lease`, and both it and a hard
reset ask for a second click on the button (it turns into "Click again to confirm"); typing a name was
slower and no safer. Deleting branches, tags or remotes, dropping stashes and discarding changes ask
first. Hooks always run: there is no option to skip them, and when one fails its whole output is shown.

**A stale `index.lock` is reported, never removed silently.** A banner explains it, and removing it is a button with a
confirmation, because another git may really be running.

## Interface

**Syntax highlighting uses syntect's parser and our own colours.** Tokens are classified into a few kinds (comment,
string, number, keyword, type, function, constant) and painted with the palette of the theme, so highlighting follows
light and dark themes and stays readable with the diff's backgrounds. It runs in the background and is skipped for
files over 20,000 lines.

**Huge diffs are cut.** A diff over 8 MB or 60,000 lines shows its start and says so; images are shown before/after when
both sides decode, and binaries are only named.

**The proportional font falls back to the monospace one** for arrows, triangles and dots, and a test checks that every
character the interface writes has a glyph.

**Settings open as a tab**, as in ThunderDB, so they can stay open next to a repository.

**The Help is inside Settings, written in the app.** It explains each feature in the three languages with no page to
load and a search of its own; the status bar and the list of shortcuts open it.

**The controls are our own, in one module.** `widgets/controls.rs` has the drop-downs, segmented choices, switches,
check boxes, option cards and menus every view uses, painted with egui and the palette of the theme. They report their
role, name and state to screen readers as egui's do. A drop-down with nine choices or more has a search field.

**On Windows the text uses Segoe UI**, read from the system's fonts folder and not shipped. If either of its two weights
can't be read, and on other systems, egui's own font is used for both.

**In narrow windows the toolbar shows only icons**, with the name in the tooltip, so no button is left out of the window.

**Several repositories are handled from the list.** Boxes, Ctrl+click and Shift+click choose them, and the strip over the
list opens, fetches, pulls, moves or removes them. Those hidden by the filter are never touched. Fetches and pulls run
four at a time and one failure doesn't stop the rest; the pull is `--ff-only`, since several at once can't stop to ask
about a merge.

**Folders of the list collapse, and stay so between sessions.** While there is a filter they are all shown open, so
nothing it finds is hidden. The box of a folder chooses everything in it, also collapsed; a range with Shift only takes
what is on screen.

**Searches ignore capitals and accents**, so `logistica` finds `Logística` (`search.rs` in the core). Git can't do that
on its own: for messages, authors and content each letter of the text goes to `git log` as a group with its accented
forms. The search by regular expression takes the text as written.

## Accounts and SSH

**Accounts use a personal access token, not OAuth.** OAuth needs an application registered with each service (and one per
GitHub Enterprise or self-hosted GitLab) and a client secret that a desktop program can't keep secret. A token works
with github.com, gitlab.com and any server of one's own, and the user decides its scopes and its expiry on the
service's own page, which ThunderGit opens with the scopes it needs already ticked.

**Adding an account is the user's "remember".** The token is checked against the service (`/user`) and only then saved,
in the system keyring under `account:<provider>:<host>:<user>`; the settings file has the account without the token.
Removing the account deletes the token. When git asks for the user or the password of that host over HTTPS (because no
credential helper answered), ThunderGit answers with the account's login and token, with the same 90-second rule as
any other saved answer.

**SSH keys are made and tried with Git for Windows' own OpenSSH** (`usr\bin\ssh-keygen.exe`, `usr\bin\ssh.exe`), the
one git runs, so a key that works in Settings works for git. The Windows OpenSSH agent is not used: Git's ssh can't talk
to it. A passphrase is asked through ThunderGit's dialog (`SSH_ASKPASS`) and can be remembered in the keyring.

**The passphrase of a new key goes to ssh-keygen as `-N`.** ssh-keygen only reads it from a terminal or from its
arguments. The process lives a fraction of a second and its arguments are visible only to the same user and to
administrators.

**"Use with git" sets the global `core.sshCommand`** to `ssh -i "<key>" -o IdentitiesOnly=yes`, which is what git
documents for choosing a key; "Back to the default keys" unsets it. Nothing is written to `~/.ssh/config`, which is the
user's.

**Pull requests open in the browser.** The page of a new pull request (merge request on GitLab, Bitbucket's too) is
built from the remote's URL; a form inside ThunderGit would duplicate the service's own, with its reviewers, labels and
templates.

## Terminal and actions

**The Terminal button opens Git Bash when Git for Windows has it**, as SourceTree does, found next to the git in use
(`…\Git\git-bash.exe`). Windows Terminal, PowerShell, cmd or a command of one's own can be chosen in Settings › Git.

**Custom actions run without a shell.** The program and its arguments, with `$REPO`, `$SHA`, `$FILE` and `$BRANCH`
replaced word by word, so a file name with spaces or quotes can't become another command. A `.cmd` or `.ps1` can be the
program when shell features are wanted.

**Applying a patch to the working tree uses `git apply` without `-3`**: the three-way fallback would also stage the
result. "Change the files and stage them" uses `--index -3` and "Commit each patch" `git am -3`.

## History and feedback

**A double click on a commit checks out its branch**, as SourceTree does: the local branch at it directly, a choice
when there are several, a new local branch for a remote one, and a detached HEAD only when no branch points there.

**Short confirmations go in the top right and close by themselves**: F5 ("repository refreshed") and every operation
that finishes well. They take no clicks, so they never cover a button. Errors keep their own notices, which stay until
they're closed.

## Staging

**Staging moves the files at once, before git answers.** The list applies what `git add` or `git restore --staged`
will most likely leave, and the status that comes after the operation confirms or corrects it. The predictions of
operations still on their way are applied on top of every status, so a status read in the middle never moves a file
back.

**After staging only the status is read again.** An operation that only moves changes between the working tree and
the index (stage, unstage, discard, a patch of lines) can't change the refs, stashes or submodules, so the four or five
git calls of a full refresh are skipped. The changes our own operations make inside `.git` are not refreshed again by
the folder watcher: the write queue has already done it.

**Warnings and hints are not progress.** `LF will be replaced by CRLF` and the like stay in the operation's output but
are not shown next to the spinner; the text there is cut with an ellipsis so it never covers the toolbar.

**Several files are chosen as in a file manager**: Ctrl+click one by one, Shift+click (or Shift+arrows) a range,
Ctrl+A all. Space, the box of a chosen file and the menu act on all of them.

**A status with the same files still reads the open diff again.** Saving a modified file a second time leaves the list as
it was, so comparing the lists isn't enough. The diff on screen stays until the new one arrives, and if it is equal
nothing changes; if it isn't, the chosen lines are forgotten, because they could now be others. The window also refreshes
when it gets the focus back: folders on a network or inside WSL don't always announce their changes.

**A file on its way is compared with the last commit.** The lists move a file before git answers, and git may take long
if a push or a commit is ahead in the queue. The index doesn't have the file yet, so its staged diff would be empty: until
the operation ends, the working tree against `HEAD` is shown, only to be read, and then the real diff. The open file is
followed to the other list.

**A state read before an operation ended is thrown away.** Refreshes and operations run at the same time; an old status
arriving after the new one would send the files back to the list they came from. It is read again instead.

**Reading a diff must not lock the index.** `git diff` writes the index to refresh its dates even with
`GIT_OPTIONAL_LOCKS=0`, and staging at that instant failed. It runs with `diff.autoRefreshIndex=false`. Staging also tries
again for a second when another program has the lock.

**A conflict is only marked as resolved by its name.** The box, the space bar and "Stage all" leave it out: `git add` would
take the file with its markers as good. "Unstage all" gives git a path, since without one it also forgets the merge.

## Repository list

**Folders are a name in each repository, and their order a list apart.** An empty folder doesn't exist. Folders never
arranged go at the end, by name, and repositories without a folder are always on top.

**Dragging is painted by the list, not by egui's drag and drop.** The row leaves the list and follows the mouse as a card,
and the others slide to their new place, so each row has an id of its own instead of an automatic one.

## WSL

**The program starts itself again when the screen is not where the environment says.** In WSL the Wayland socket can be
missing from `XDG_RUNTIME_DIR`, because systemd mounts that folder again on top of it, and the window didn't open. The
variable can't be changed from inside (that is `unsafe` in Rust), so `display.rs` runs the same executable again, in the
same process, with `WAYLAND_DISPLAY` set to the whole path in `/mnt/wslg`, or without it to use X11.

**The window to choose files is checked after it fails.** On Linux it needs the desktop portal or `zenity`, and without them
`rfd` answers the same as when the user cancels. Only then `chooser.rs` looks for both, to tell what to install. The .deb
recommends `zenity` for systems without a desktop, such as WSL.

**Links, folders and terminals on Linux are opened by ThunderGit itself** (`desktop.rs`). egui's way needs a browser inside
Linux and says nothing when there is none, which is the usual case in WSL. There, the programs of Windows are called; if
nothing can open an address, it is shown so it can be copied. The terminal goes through `rundll32`: started directly,
`conhost` gets our input and output, shows no window and ends. Only a real WSL shows this, not a simulated one.

**ThunderGit creates the first keyring and tells the system the screen.** On WSL there is no desktop session that does either, so
no password could be saved. The keyring asks for a password of its own the first time, and again after WSL restarts.

## Updates

**Each kind of installation updates itself in its own way.** The file is always checked against the release's SHA-256
first. The .deb goes through `apt`, so that the system keeps knowing what is installed: `pkexec` asks for the password
and, where there is none (WSL), a terminal does with `sudo`; ThunderGit never sees it. The AppImage is written next to the
old one and renamed over it. On macOS the .dmg is mounted, the signature of the copy is checked and the old app is only
deleted once the new one is in its place. What can't be updated this way (.tar.gz, .msi, portable) opens the download page.

**A version is only offered once its file is there.** The .dmg can take hours to arrive after the release is published; until
`SHA256SUMS.txt` lists it, a Mac says nothing about the new version.

## Other languages and systems

**git always speaks English to us.** Conflicts, locks and questions about passwords are recognized by git's words, and
`LC_ALL=C.UTF-8` is not enough: with `LANGUAGE` set, as Ubuntu does in Spanish, git still translates. So `LANGUAGE=en` too.

**The watcher doesn't follow links.** A link to a big folder outside the repository would use up the watches that Linux gives
each user. If some folder can't be watched, the rest still are, and it is only written in the log.

**Not being able to read the keyring is not an error on screen.** Without a secret service, every password question would
bring a notice; the question itself is enough. Failing to save does say so, because the user asked for it.

**The editor of the rebase is looked at before the password helper.** git gives both the same environment, so ThunderGit
run as `--sequence-editor` would take itself for a question about a password. `app/tests/helper.rs` runs the real
executable, which the other tests don't.

## Statistics

**People are joined by email or by name.** The same person often commits with two emails, or with one that has a letter
wrong in its domain (`company.com`, `copmany.com`), which counts as the same if what goes before the @ is equal. Two
people with exactly the same name would be counted as one, which is rarer. `.mailmap` is not read.

**The day and hour are the author's.** A commit made at 23:00 in another country counts at 23:00.

## Forced operations

**Forcing is a box in the confirmation, not another menu entry.** Deleting a branch offers "Delete even if not merged
(-D)"; ticking it makes the button ask for a second click, as every forced operation does.

## Continuous integration

**macOS has a workflow of its own and only runs for a release.** GitHub cancels a job after 15 minutes if it has no Mac
free, about one in four times. So the tests on macOS run when a version is tagged and not on each commit, the release
doesn't wait for the .dmg, and `macos.yml` starts itself again until it gets a Mac and then adds the .dmg to the release,
published or not. Until then its download link gives a 404.

**Linux packages are built on Ubuntu 22.04 and macOS gets one universal .dmg.** The oldest runner gives the oldest glibc
(2.35), which decides the distributions they run on. One .dmg for both processors is bigger, but nobody has to know which
Mac they have.

**The app doesn't register itself to open folders on Linux.** Declaring `inode/directory` in the menu entry can make it the
default file manager of some desktops.
