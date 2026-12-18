//! SSH keys: the ones in `~/.ssh`, making a new one, trying it against a host, and choosing
//! the one git uses.
//!
//! The `ssh` and `ssh-keygen` of Git for Windows are used when they are there: they are the
//! ones git itself runs, so what works here works for git.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use thundergit_core::secrets::Secret;

/// The longest a connection test may take.
const TEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyKind {
    #[default]
    Ed25519,
    Rsa,
}

impl KeyKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ed25519 => "ED25519",
            Self::Rsa => "RSA 4096",
        }
    }

    pub fn file_name(self) -> &'static str {
        match self {
            Self::Ed25519 => "id_ed25519",
            Self::Rsa => "id_rsa",
        }
    }
}

/// A key pair found in `~/.ssh`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyInfo {
    pub private: PathBuf,
    /// The `.pub` file's line: what goes into GitHub or GitLab.
    pub public: String,
    /// `ssh-ed25519`, `ssh-rsa`…
    pub kind: String,
    pub comment: String,
    /// `SHA256:…`, when ssh-keygen could read it.
    pub fingerprint: String,
}

impl KeyInfo {
    pub fn file_name(&self) -> String {
        self.private
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// The user's `~/.ssh` folder.
pub fn ssh_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".ssh")
}

/// A program of OpenSSH: Git for Windows' own copy when `git_exe` belongs to one, otherwise the
/// one in the `PATH`.
pub fn tool(git_exe: &Path, name: &str) -> PathBuf {
    if cfg!(windows) {
        let exe = format!("{name}.exe");
        let found = git_exe.ancestors().skip(1).take(4).find_map(|dir| {
            let candidate = dir.join("usr").join("bin").join(&exe);
            candidate.is_file().then_some(candidate)
        });
        if let Some(found) = found {
            return found;
        }
    }
    PathBuf::from(name)
}

fn command(program: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn combined(output: &std::process::Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let err = String::from_utf8_lossy(&output.stderr);
    if !err.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&err);
    }
    text.trim().to_owned()
}

/// The key pairs in `dir`: every `x.pub` with its `x` next to it.
pub async fn list(git_exe: &Path, dir: &Path) -> Vec<KeyInfo> {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return Vec::new();
    };
    let keygen = tool(git_exe, "ssh-keygen");
    let mut keys = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "pub") {
            continue;
        }
        let private = path.with_extension("");
        if !private.is_file() {
            continue;
        }
        let Ok(public) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        let public = public.trim().to_owned();
        let mut words = public.split_whitespace();
        let kind = words.next().unwrap_or_default().to_owned();
        let _blob = words.next();
        let comment = words.collect::<Vec<_>>().join(" ");
        let fingerprint = match command(&keygen).arg("-lf").arg(&path).output().await {
            Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned(),
            _ => String::new(),
        };
        keys.push(KeyInfo {
            private,
            public,
            kind,
            comment,
            fingerprint,
        });
    }
    keys.sort_by(|a, b| a.private.cmp(&b.private));
    keys
}

/// Whether `name` can be a key's file name in `~/.ssh`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !name.starts_with('.')
        && !name.ends_with(".pub")
}

/// Makes a new key pair at `dir/name`. Never overwrites one.
pub async fn generate(
    git_exe: &Path,
    dir: &Path,
    kind: KeyKind,
    name: &str,
    comment: &str,
    passphrase: &Secret,
) -> Result<PathBuf, String> {
    if !valid_name(name) {
        return Err(format!("not a valid file name: {name}"));
    }
    let path = dir.join(name);
    if path.exists() || path.with_extension("pub").exists() {
        return Err(format!("{} already exists", path.display()));
    }
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| e.to_string())?;
    let mut call = command(&tool(git_exe, "ssh-keygen"));
    call.arg("-q");
    match kind {
        KeyKind::Ed25519 => call.args(["-t", "ed25519"]),
        KeyKind::Rsa => call.args(["-t", "rsa", "-b", "4096"]),
    };
    call.arg("-C").arg(comment).arg("-f").arg(&path);
    // ssh-keygen only takes the passphrase from a terminal or from -N.
    call.arg("-N").arg(passphrase.expose());
    let output = call.output().await.map_err(|e| e.to_string())?;
    if output.status.success() && path.is_file() {
        Ok(path)
    } else {
        Err(combined(&output))
    }
}

/// The user name ssh logs in with on a host: `git` for every known service.
pub fn ssh_target(host: &str) -> String {
    format!("git@{}", crate::hosting::clean_host(host))
}

/// Tries to log in to `host` (`ssh -T git@host`), with `key` if one is given. A passphrase is
/// asked through ThunderGit's dialog (`env` has `SSH_ASKPASS`). The text is what the host said:
/// GitHub and GitLab greet the user by name when it works.
pub async fn test(
    git_exe: &Path,
    env: &[(OsString, OsString)],
    host: &str,
    key: Option<&Path>,
) -> Result<String, String> {
    let mut call = command(&tool(git_exe, "ssh"));
    call.envs(env.iter().map(|(k, v)| (k, v)));
    call.args([
        "-T",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "-o",
        "ConnectTimeout=15",
    ]);
    if let Some(key) = key {
        call.arg("-i").arg(key).args(["-o", "IdentitiesOnly=yes"]);
    }
    call.arg(ssh_target(host));
    let output = tokio::time::timeout(TEST_TIMEOUT, call.output())
        .await
        .map_err(|_| "the host did not answer".to_owned())?
        .map_err(|e| e.to_string())?;
    let text = combined(&output);
    // GitHub ends with 1 ("does not provide shell access") even when the key works.
    if greeted(&text) { Ok(text) } else { Err(text) }
}

/// Whether the host's answer says the key was accepted.
pub fn greeted(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("successfully authenticated")
        || lower.contains("welcome to gitlab")
        || lower.contains("authenticated via ssh key")
        || lower.contains("logged in as")
}

/// The `core.sshCommand` that makes git use `key`.
pub fn ssh_command(key: &Path) -> String {
    // git runs it through sh: forward slashes and double quotes are safe there.
    let path = key.display().to_string().replace('\\', "/");
    format!("ssh -i \"{path}\" -o IdentitiesOnly=yes")
}

/// The key a `core.sshCommand` written by [`ssh_command`] uses.
pub fn key_of_command(command: &str) -> Option<PathBuf> {
    let rest = command.trim().strip_prefix("ssh -i \"")?;
    let (path, _) = rest.split_once('"')?;
    Some(PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names_and_commands() {
        assert!(valid_name("id_ed25519_work"));
        assert!(!valid_name("../id"));
        assert!(!valid_name("id.pub"));
        assert!(!valid_name(".hidden"));
        let command = ssh_command(Path::new("C:\\Users\\me\\.ssh\\id_ed25519"));
        assert_eq!(
            command,
            "ssh -i \"C:/Users/me/.ssh/id_ed25519\" -o IdentitiesOnly=yes"
        );
        assert_eq!(
            key_of_command(&command),
            Some(PathBuf::from("C:/Users/me/.ssh/id_ed25519"))
        );
        assert!(greeted(
            "Hi oscar! You've successfully authenticated, but GitHub does not provide shell access."
        ));
        assert!(greeted("Welcome to GitLab, @oscar!"));
        assert!(!greeted("git@github.com: Permission denied (publickey)."));
    }

    #[tokio::test]
    async fn a_new_key_is_listed() {
        let dir = tempfile::tempdir().unwrap();
        let git = thundergit_git::detect::locate("");
        let passphrase = Secret::new("");
        let made = generate(
            &git,
            dir.path(),
            KeyKind::Ed25519,
            "id_test",
            "test@thundergit",
            &passphrase,
        )
        .await;
        let Ok(path) = made else {
            // No ssh-keygen on this machine: nothing else to check.
            return;
        };
        assert!(path.is_file());
        let keys = list(&git, dir.path()).await;
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].kind, "ssh-ed25519");
        assert_eq!(keys[0].comment, "test@thundergit");
        assert!(keys[0].fingerprint.starts_with("SHA256:"));
        // Never overwrites.
        assert!(
            generate(
                &git,
                dir.path(),
                KeyKind::Ed25519,
                "id_test",
                "x",
                &passphrase
            )
            .await
            .is_err()
        );
    }
}
