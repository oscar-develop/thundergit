//! What ThunderGit asks of the operating system: file pickers, the file explorer, a terminal
//! and an editor. Nothing here waits: programs are started and left alone, and the pickers
//! answer through a channel.

use std::path::{Path, PathBuf};
use std::process::Command;

use thundergit_core::UiError;
use thundergit_core::link::Waker;
use thundergit_core::settings::{Settings, TerminalKind};
use tokio::sync::oneshot;

use crate::chooser::{self, Answer};
use crate::i18n::{self, tr};

/// The user's folder. On WSL the one of Windows can be in the environment too: it isn't used.
pub fn home() -> PathBuf {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name).map_or_else(std::env::temp_dir, PathBuf::from)
}

/// Starts a program without waiting for it. On Windows, without a console window.
pub fn spawn(mut command: Command) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let child = command.spawn()?;
    // On Unix a program that ends stays in the list until someone asks for it.
    #[cfg(unix)]
    std::thread::spawn(move || { child }.wait());
    #[cfg(not(unix))]
    drop(child);
    Ok(())
}

/// Splits a command line typed in the settings into the program and its arguments. Double
/// quotes group words with spaces.
pub fn split_command(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    words.push(std::mem::take(&mut word));
                    any = false;
                }
            }
            c => {
                word.push(c);
                any = true;
            }
        }
    }
    if any {
        words.push(word);
    }
    words
}

/// A user command with `{path}` (or the path at the end) and `{dir}` replaced.
fn user_command(line: &str, path: &Path, dir: &Path) -> Option<Command> {
    let words = split_command(line);
    let (program, rest) = words.split_first()?;
    let mut command = Command::new(program);
    let mut placed = false;
    for word in rest {
        if word.contains("{path}") || word.contains("{dir}") {
            placed |= word.contains("{path}");
            command.arg(
                word.replace("{path}", &path.to_string_lossy())
                    .replace("{dir}", &dir.to_string_lossy()),
            );
        } else {
            command.arg(word);
        }
    }
    if !placed && path != dir {
        command.arg(path);
    }
    command.current_dir(dir);
    Some(command)
}

/// Opens a folder in the file explorer.
#[cfg(target_os = "linux")]
pub use crate::desktop::open_folder;

/// Opens a folder in the file explorer.
#[cfg(not(target_os = "linux"))]
pub fn open_folder(dir: &Path) -> std::io::Result<()> {
    let mut command = Command::new(if cfg!(windows) { "explorer" } else { "open" });
    command.arg(dir);
    // explorer.exe returns 1 even when it works: it is not waited for.
    command.spawn().map(drop)
}

/// Shows a file selected in the file explorer.
#[cfg(target_os = "linux")]
pub use crate::desktop::reveal;

/// Shows a file selected in the file explorer.
#[cfg(not(target_os = "linux"))]
pub fn reveal(path: &Path) -> std::io::Result<()> {
    if cfg!(windows) {
        let mut command = Command::new("explorer");
        command.arg(format!("/select,{}", path.display()));
        return command.spawn().map(drop);
    }
    let mut command = Command::new("open");
    command.arg("-R").arg(path);
    command.spawn().map(drop)
}

/// Opens a file with the configured editor, or with the system's default program.
pub fn open_file(editor: &str, path: &Path, dir: &Path) -> std::io::Result<()> {
    if let Some(command) = user_command(editor, path, dir) {
        return spawn(command);
    }
    open_with_default(path, dir)
}

#[cfg(target_os = "linux")]
fn open_with_default(path: &Path, _dir: &Path) -> std::io::Result<()> {
    crate::desktop::open_file(path)
}

#[cfg(not(target_os = "linux"))]
fn open_with_default(path: &Path, dir: &Path) -> std::io::Result<()> {
    let mut command = if cfg!(windows) {
        let mut command = Command::new("cmd");
        command.args(["/c", "start", ""]).arg(path);
        command
    } else {
        let mut command = Command::new("open");
        command.arg(path);
        command
    };
    command.current_dir(dir);
    spawn(command)
}

/// Windows' "Open with" dialog for a file: the user picks the program, once or always.
pub fn open_with(path: &Path) -> std::io::Result<()> {
    let mut command = Command::new("rundll32.exe");
    command
        .arg("shell32.dll,OpenAs_RunDLL")
        .arg(path.to_string_lossy().replace('/', "\\"));
    command.spawn().map(drop)
}

/// Git Bash, from the Git for Windows that `git_exe` belongs to (`…\Git\cmd\git.exe`,
/// `…\Git\mingw64\bin\git.exe`), or from the usual install folders.
pub fn git_bash(git_exe: &Path) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let resolved = if git_exe.is_absolute() {
        Some(git_exe.to_owned())
    } else {
        which("git.exe")
    };
    let from_git = resolved.and_then(|exe| {
        exe.ancestors()
            .skip(1)
            .take(4)
            .map(|dir| dir.join("git-bash.exe"))
            .find(|p| p.is_file())
    });
    from_git.or_else(|| {
        ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .flat_map(|base| {
                let base = PathBuf::from(base);
                [
                    base.join("Git").join("git-bash.exe"),
                    base.join("Programs").join("Git").join("git-bash.exe"),
                ]
            })
            .find(|p| p.is_file())
    })
}

/// In a new console window (cmd's `start`), a program with its arguments.
fn console(program: &str, args: &[&str], dir: &Path) -> std::io::Result<()> {
    let mut command = Command::new("cmd");
    command
        .args(["/c", "start", "", program])
        .args(args)
        .current_dir(dir);
    spawn(command)
}

/// Opens a terminal in the folder, the one chosen in the settings. `Auto` is Git Bash when it
/// is there, as in SourceTree.
pub fn open_terminal(settings: &Settings, git_exe: &Path, dir: &Path) -> std::io::Result<()> {
    let kind = settings.terminal_kind;
    if kind == TerminalKind::Custom
        && let Some(command) = user_command(&settings.terminal, dir, dir)
    {
        // A terminal needs its own window: no CREATE_NO_WINDOW here.
        #[cfg(windows)]
        return { command }.spawn().map(drop);
        #[cfg(not(windows))]
        return spawn(command);
    }
    if cfg!(windows) {
        if matches!(kind, TerminalKind::Auto | TerminalKind::GitBash)
            && let Some(bash) = git_bash(git_exe)
        {
            let mut command = Command::new(bash);
            command
                .arg(format!("--cd={}", dir.display()))
                .current_dir(dir);
            return command.spawn().map(drop);
        }
        match kind {
            TerminalKind::PowerShell => {
                let program = if which("pwsh.exe").is_some() {
                    "pwsh.exe"
                } else {
                    "powershell.exe"
                };
                return console(program, &["-NoExit"], dir);
            }
            TerminalKind::Cmd => return console("cmd.exe", &["/K"], dir),
            _ => {}
        }
        if which("wt.exe").is_some() {
            let mut command = Command::new("wt.exe");
            command.arg("-d").arg(dir);
            return command.spawn().map(drop);
        }
        let mut command = Command::new("cmd");
        command
            .args(["/c", "start", "", "cmd.exe", "/K"])
            .current_dir(dir);
        return spawn(command);
    }
    if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.args(["-a", "Terminal"]).arg(dir);
        return command.spawn().map(drop);
    }
    #[cfg(target_os = "linux")]
    return crate::desktop::open_terminal(dir);
    #[cfg(not(target_os = "linux"))]
    Err(std::io::ErrorKind::Unsupported.into())
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// The notice for when the window to choose files can't be opened.
pub fn no_chooser() -> UiError {
    UiError::new(i18n::NO_FILE_CHOOSER, tr(i18n::NO_FILE_CHOOSER_HELP))
}

/// Asks for a folder without blocking the window.
pub fn pick_folder(
    runtime: &tokio::runtime::Handle,
    waker: Waker,
    start: Option<PathBuf>,
) -> oneshot::Receiver<Answer> {
    let (tx, rx) = oneshot::channel();
    runtime.spawn(async move {
        let dialog = chooser::dialog(start.filter(|s| s.is_dir()), "").await;
        let picked = dialog.pick_folder().await;
        let _ = tx.send(chooser::answer(picked).await);
        waker();
    });
    rx
}

/// Asks for a file to open without blocking the window.
pub fn pick_file(
    runtime: &tokio::runtime::Handle,
    waker: Waker,
    extensions: &'static [&'static str],
) -> oneshot::Receiver<Answer> {
    let (tx, rx) = oneshot::channel();
    runtime.spawn(async move {
        let picked = chooser::dialog(None, "")
            .await
            .add_filter(extensions.join(", "), extensions)
            .add_filter("*", &["*"])
            .pick_file()
            .await;
        let _ = tx.send(chooser::answer(picked).await);
        waker();
    });
    rx
}

/// Asks where to save a file without blocking the window.
pub fn save_file(
    runtime: &tokio::runtime::Handle,
    waker: Waker,
    name: String,
    extension: &'static str,
) -> oneshot::Receiver<Answer> {
    let (tx, rx) = oneshot::channel();
    runtime.spawn(async move {
        let picked = chooser::dialog(None, &name)
            .await
            .add_filter(extension, &[extension])
            .save_file()
            .await;
        let _ = tx.send(chooser::answer_to_save(picked, &name).await);
        waker();
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_split_like_a_shell() {
        assert_eq!(
            split_command(r#""C:\Program Files\Code\code.exe" --wait  -g"#),
            ["C:\\Program Files\\Code\\code.exe", "--wait", "-g"]
        );
        assert_eq!(split_command("  "), Vec::<String>::new());
        assert_eq!(split_command(r#"a "" b"#), ["a", "", "b"]);
    }
}
