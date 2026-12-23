//! Credentials asked by git (`GIT_ASKPASS`, `SSH_ASKPASS`) answered from ThunderGit's own
//! window.
//!
//! Git runs this same executable with the question as its only argument. That copy connects to
//! the running ThunderGit over a local socket with a one-time token, the window shows the
//! question, and the answer goes back to git through the standard output. Nothing is stored
//! unless the user asks for it in the dialog, and then only in the system keyring.

use std::ffi::OsString;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use thundergit_core::secrets::Secret;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

/// Environment variables the helper copy reads.
pub const PORT_VAR: &str = "THUNDERGIT_ASKPASS_PORT";
pub const TOKEN_VAR: &str = "THUNDERGIT_ASKPASS_TOKEN";

/// A question from git, waiting for the user.
#[derive(Debug)]
pub struct Prompt {
    /// `Username for 'https://github.com': `, `Enter passphrase for key '…': `…
    pub text: String,
    /// `None` cancels: git gets an empty answer and fails.
    pub reply: oneshot::Sender<Option<Secret>>,
}

impl Prompt {
    /// Whether the answer is secret (a password, a token, a passphrase).
    pub fn is_secret(&self) -> bool {
        let lower = self.text.to_lowercase();
        !lower.starts_with("username")
    }
}

/// Listens for the helper copies while ThunderGit is open.
pub struct Server {
    pub env: Vec<(OsString, OsString)>,
}

fn token() -> String {
    let mut out = String::new();
    for _ in 0..2 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        hasher.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out
}

impl Server {
    /// Starts listening. `exe` is this program, which git will run to ask.
    pub async fn start(exe: &Path, prompts: mpsc::Sender<Prompt>) -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let token = token();
        let expected = token.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let prompts = prompts.clone();
                let expected = expected.clone();
                tokio::spawn(async move {
                    if let Err(e) = serve(stream, &expected, prompts).await {
                        log::warn!("credentials prompt failed: {e}");
                    }
                });
            }
        });
        let exe = OsString::from(exe.as_os_str());
        Ok(Self {
            env: vec![
                ("GIT_ASKPASS".into(), exe.clone()),
                ("SSH_ASKPASS".into(), exe),
                ("SSH_ASKPASS_REQUIRE".into(), "force".into()),
                // Without a terminal, ssh needs a display to use SSH_ASKPASS on Unix.
                (
                    "DISPLAY".into(),
                    std::env::var_os("DISPLAY").unwrap_or_else(|| ":0".into()),
                ),
                (PORT_VAR.into(), port.to_string().into()),
                (TOKEN_VAR.into(), token.into()),
            ],
        })
    }
}

async fn serve(
    stream: tokio::net::TcpStream,
    expected: &str,
    prompts: mpsc::Sender<Prompt>,
) -> std::io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut lines = tokio::io::BufReader::new(read).lines();
    let token = lines.next_line().await?.unwrap_or_default();
    if token != expected {
        return Ok(());
    }
    let text = lines.next_line().await?.unwrap_or_default();
    let (tx, rx) = oneshot::channel();
    if prompts.send(Prompt { text, reply: tx }).await.is_err() {
        write.write_all(b"CANCEL\n").await?;
        return Ok(());
    }
    let answer = rx.await.ok().flatten();
    match answer {
        Some(secret) => {
            let mut line = String::from("OK ");
            line.push_str(&secret.expose().replace(['\n', '\r'], ""));
            line.push('\n');
            write.write_all(line.as_bytes()).await?;
        }
        None => write.write_all(b"CANCEL\n").await?,
    }
    Ok(())
}

/// The helper side: when git runs this program to ask something. `None` if this is not such a
/// run (the normal start of the window).
pub fn client() -> Option<i32> {
    let port: u16 = std::env::var(PORT_VAR).ok()?.parse().ok()?;
    let token = std::env::var(TOKEN_VAR).ok()?;
    let prompt = std::env::args_os().nth(1).unwrap_or_default();
    let prompt = prompt.to_string_lossy();
    Some(match ask(port, &token, &prompt) {
        Some(answer) => {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{answer}");
            let _ = out.flush();
            0
        }
        None => 1,
    })
}

fn ask(port: u16, token: &str, prompt: &str) -> Option<String> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5)).ok()?;
    let prompt = prompt.replace(['\n', '\r'], " ");
    stream
        .write_all(format!("{token}\n{prompt}\n").as_bytes())
        .ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    line.trim_end_matches(['\n', '\r'])
        .strip_prefix("OK ")
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_question_goes_to_the_window_and_back() {
        let (tx, mut rx) = mpsc::channel(4);
        let server = Server::start(Path::new("x"), tx).await.unwrap();
        let get = |k: &str| {
            server
                .env
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.to_string_lossy().into_owned())
                .unwrap()
        };
        let (port, token) = (get(PORT_VAR).parse().unwrap(), get(TOKEN_VAR));
        let asking = {
            let token = token.clone();
            std::thread::spawn(move || ask(port, &token, "Password for 'https://host': "))
        };
        let prompt = rx.recv().await.unwrap();
        assert!(prompt.is_secret());
        assert_eq!(prompt.text, "Password for 'https://host': ");
        prompt.reply.send(Some(Secret::new("s3creto"))).unwrap();
        assert_eq!(asking.join().unwrap().as_deref(), Some("s3creto"));

        // A wrong token gets nothing.
        let bad = std::thread::spawn(move || ask(port, "wrong", "Username: "));
        assert_eq!(bad.join().unwrap(), None);

        // Cancelling gives git nothing.
        let cancelled = std::thread::spawn(move || ask(port, &token, "Username for x: "));
        let prompt = rx.recv().await.unwrap();
        assert!(!prompt.is_secret());
        prompt.reply.send(None).unwrap();
        assert_eq!(cancelled.join().unwrap(), None);
    }
}
