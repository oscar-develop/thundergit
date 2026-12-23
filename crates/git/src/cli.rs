//! Runs the system's `git` as a child process: asynchronous, without a console window on
//! Windows, with its progress parsed as it arrives and cancellable at any moment.
//!
//! Going through the real `git` keeps the user's configuration, hooks, credential helpers, SSH
//! and GPG working exactly as in a terminal.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::error::GitError;
use crate::progress::{self, Progress};

/// Called with each progress line git prints.
pub type OnProgress = Arc<dyn Fn(Progress) + Send + Sync>;

/// How to reach the `git` executable, plus the environment every call gets.
#[derive(Clone, Debug)]
pub struct Git {
    pub exe: PathBuf,
    /// Extra environment: the credentials prompt (`GIT_ASKPASS`) and the like.
    pub env: Vec<(OsString, OsString)>,
    /// This program, to act as the editor of an interactive rebase. Without it, `cp` from
    /// Git's own shell does that job.
    pub helper: Option<PathBuf>,
}

/// What a finished `git` call left.
#[derive(Clone, Debug, Default)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    /// Without the intermediate progress lines.
    pub stderr: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Both outputs together, as a terminal would show them.
    pub fn combined(&self) -> String {
        let out = String::from_utf8_lossy(&self.stdout);
        let mut text = String::new();
        if !out.trim().is_empty() {
            text.push_str(out.trim_end());
        }
        if !self.stderr.trim().is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(self.stderr.trim_end());
        }
        text
    }
}

/// One call to git.
#[derive(Default)]
pub struct Call {
    pub args: Vec<OsString>,
    pub stdin: Option<Vec<u8>>,
    pub env: Vec<(OsString, OsString)>,
    pub progress: Option<OnProgress>,
    pub cancel: Option<CancellationToken>,
    /// A read: it doesn't take optional locks (`index.lock`) that would get in the way of
    /// other tools.
    pub read_only: bool,
}

impl Call {
    pub fn new<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Self {
            args: args.into_iter().map(|a| a.as_ref().to_owned()).collect(),
            ..Self::default()
        }
    }

    pub fn read<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Self {
            read_only: true,
            ..Self::new(args)
        }
    }

    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.args.push(arg.as_ref().to_owned());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args
            .extend(args.into_iter().map(|a| a.as_ref().to_owned()));
        self
    }

    pub fn stdin(mut self, input: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    pub fn env(mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Self {
        self.env
            .push((key.as_ref().to_owned(), value.as_ref().to_owned()));
        self
    }

    pub fn progress(mut self, progress: Option<OnProgress>) -> Self {
        self.progress = progress;
        self
    }

    pub fn cancel(mut self, cancel: Option<CancellationToken>) -> Self {
        self.cancel = cancel;
        self
    }
}

impl Git {
    pub fn new(exe: impl Into<PathBuf>) -> Self {
        Self {
            exe: exe.into(),
            env: Vec::new(),
            helper: None,
        }
    }

    fn command(&self, dir: &Path, call: &Call) -> Command {
        let mut command = Command::new(&self.exe);
        command
            .current_dir(dir)
            // Machine-friendly output that doesn't depend on the user's taste.
            .args(["-c", "core.quotepath=false", "-c", "color.ui=false"])
            .args(&call.args)
            // Nothing may wait for a terminal that doesn't exist.
            .env("GIT_TERMINAL_PROMPT", "0")
            // In English: conflicts, locks and credentials are recognized by git's own words. It
            // is this variable and not `LC_ALL` because that one would change the encoding too.
            .env("LANGUAGE", "en")
            .env("GIT_EDITOR", "true")
            .env("GIT_MERGE_AUTOEDIT", "no")
            .env("GIT_PAGER", "cat")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .stdin(if call.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if call.read_only {
            command.env("GIT_OPTIONAL_LOCKS", "0");
        }
        for (key, value) in self.env.iter().chain(&call.env) {
            command.env(key, value);
        }
        #[cfg(windows)]
        {
            /// No console window flashes for each call.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
    }

    /// Runs git and waits for it. A non-zero exit is not an error here: the output says why.
    pub async fn run(&self, dir: &Path, call: Call) -> Result<Output, GitError> {
        self.exec(dir, call, true, |_| {}).await
    }

    /// Like `run`, but fails with git's own output when the exit code isn't zero.
    pub async fn ok(&self, dir: &Path, call: Call) -> Result<Output, GitError> {
        let args = describe(&call.args);
        let output = self.run(dir, call).await?;
        if output.success() {
            Ok(output)
        } else {
            Err(GitError::Failed {
                command: args,
                code: output.code,
                output: output.combined(),
            })
        }
    }

    /// Runs git and hands over its standard output in pieces as it arrives (for very long
    /// listings). The pieces are not stored in `Output::stdout`.
    pub async fn stream(
        &self,
        dir: &Path,
        call: Call,
        chunk: impl FnMut(&[u8]),
    ) -> Result<Output, GitError> {
        self.exec(dir, call, false, chunk).await
    }

    async fn exec(
        &self,
        dir: &Path,
        call: Call,
        collect: bool,
        mut chunk: impl FnMut(&[u8]),
    ) -> Result<Output, GitError> {
        let mut command = self.command(dir, &call);
        log::debug!("git {}", describe(&call.args));
        let mut child = command.spawn().map_err(|e| GitError::Spawn {
            exe: self.exe.clone(),
            source: e,
        })?;
        if let Some(input) = call.stdin.clone()
            && let Some(mut stdin) = child.stdin.take()
        {
            tokio::spawn(async move {
                let _ = stdin.write_all(&input).await;
                let _ = stdin.shutdown().await;
            });
        }
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let progress = call.progress.clone();
        let err_task = tokio::spawn(read_stderr(stderr, progress));
        let cancel = call.cancel.clone().unwrap_or_default();
        let mut collected = Vec::new();
        let read = async {
            if let Some(mut out) = stdout {
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match out.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            chunk(&buf[..n]);
                            if collect {
                                collected.extend_from_slice(&buf[..n]);
                            }
                        }
                    }
                }
            }
        };
        tokio::select! {
            () = read => {}
            () = cancel.cancelled() => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(GitError::Cancelled);
            }
        }
        let status = tokio::select! {
            status = child.wait() => status.map_err(|e| GitError::Spawn { exe: self.exe.clone(), source: e })?,
            () = cancel.cancelled() => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(GitError::Cancelled);
            }
        };
        let stderr = err_task.await.unwrap_or_default();
        Ok(Output {
            code: status.code(),
            stdout: collected,
            stderr,
        })
    }
}

/// Reads the error output, reporting the progress lines and keeping only the last of each
/// kind so a long clone doesn't keep megabytes of percentages.
async fn read_stderr(
    stream: Option<impl AsyncRead + Unpin>,
    progress: Option<OnProgress>,
) -> String {
    let Some(mut stream) = stream else {
        return String::new();
    };
    let mut kept = String::new();
    let mut line = Vec::new();
    let mut buf = vec![0u8; 8 * 1024];
    let flush = |line: &mut Vec<u8>, kept: &mut String, end: u8| {
        let text = String::from_utf8_lossy(line).into_owned();
        line.clear();
        match progress::parse(&text) {
            Some(p) => {
                if let Some(report) = &progress {
                    report(p);
                }
                // Only the final state of a progress line is kept.
                if end == b'\n' {
                    kept.push_str(text.trim_end());
                    kept.push('\n');
                }
            }
            None if !text.trim().is_empty() => {
                // Warnings and hints (`LF will be replaced by CRLF`…) are not what it is doing:
                // they stay in the output but are not shown as progress.
                let advice = ["warning:", "hint:"]
                    .iter()
                    .any(|p| text.trim_start().starts_with(p));
                if !advice && let Some(report) = &progress {
                    report(Progress::message(text.trim()));
                }
                kept.push_str(text.trim_end());
                kept.push('\n');
            }
            None => {}
        }
    };
    loop {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                for &b in &buf[..n] {
                    if b == b'\r' || b == b'\n' {
                        flush(&mut line, &mut kept, b);
                    } else {
                        line.push(b);
                    }
                }
            }
        }
    }
    if !line.is_empty() {
        flush(&mut line, &mut kept, b'\n');
    }
    kept
}

/// The arguments as they would be typed, for logs and error messages.
pub fn describe(args: &[OsString]) -> String {
    args.iter()
        .map(|a| {
            let a = a.to_string_lossy();
            if a.contains(' ') || a.is_empty() {
                format!("\"{a}\"")
            } else {
                a.into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A path as git's shell wants it inside a command line: forward slashes and single quotes.
pub fn shell_quote(path: &Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    format!("'{}'", text.replace('\'', r"'\''"))
}
