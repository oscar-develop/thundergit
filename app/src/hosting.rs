//! GitHub and GitLab: what ThunderGit asks of their APIs with the token of an account (who it
//! is, its repositories, a new repository, a new SSH key) and the web pages of a remote (the
//! repository, a new pull or merge request).
//!
//! Tokens live in the system keyring; they are read right before a request, off the window's
//! thread, and never logged.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use thundergit_core::link::Waker;
use thundergit_core::secrets::{Secret, SecretStore};
use thundergit_core::settings::{Account, Provider};
use tokio::sync::oneshot;

/// Pages of 100 repositories asked at most.
const MAX_PAGES: u32 = 10;

/// Who the token belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub login: String,
    pub name: String,
}

/// A repository of the account, as the service lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRepo {
    /// `owner/name`, or `group/subgroup/name` on GitLab.
    pub full_name: String,
    pub description: String,
    pub private: bool,
    pub https_url: String,
    pub ssh_url: String,
    pub web_url: String,
}

impl RemoteRepo {
    pub fn clone_url(&self, account: &Account) -> &str {
        match account.protocol {
            thundergit_core::settings::Protocol::Https => &self.https_url,
            thundergit_core::settings::Protocol::Ssh => &self.ssh_url,
        }
    }
}

/// The API's root for a provider and host. A host written with `http://` (a server of one's own
/// without TLS) is reached over HTTP; anything else over HTTPS.
pub fn api_base(provider: Provider, host: &str) -> String {
    let scheme = scheme(host);
    let host = clean_host(host);
    match provider {
        Provider::GitHub if host == "github.com" => "https://api.github.com".into(),
        Provider::GitHub => format!("{scheme}://{host}/api/v3"),
        Provider::GitLab => format!("{scheme}://{host}/api/v4"),
    }
}

/// `http` when the host was written with `http://`, `https` otherwise.
pub fn scheme(host: &str) -> &'static str {
    if host.trim().to_lowercase().starts_with("http://") {
        "http"
    } else {
        "https"
    }
}

/// `https://github.com/` → `github.com`.
pub fn clean_host(host: &str) -> String {
    host.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_lowercase()
}

/// The page where a token with the scopes ThunderGit needs is created.
pub fn token_page(provider: Provider, host: &str) -> String {
    let scheme = scheme(host);
    let host = clean_host(host);
    match provider {
        Provider::GitHub => format!(
            "{scheme}://{host}/settings/tokens/new?scopes=repo,read:user,admin:public_key&description=ThunderGit"
        ),
        Provider::GitLab => format!(
            "{scheme}://{host}/-/user_settings/personal_access_tokens?name=ThunderGit&scopes=api,read_user,write_repository"
        ),
    }
}

/// The page where an SSH key is added by hand.
pub fn ssh_keys_page(provider: Provider, host: &str) -> String {
    let scheme = scheme(host);
    let host = clean_host(host);
    match provider {
        Provider::GitHub => format!("{scheme}://{host}/settings/ssh/new"),
        Provider::GitLab => format!("{scheme}://{host}/-/user_settings/ssh_keys"),
    }
}

fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(concat!("ThunderGit/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .build()
}

fn request(
    provider: Provider,
    method: reqwest::Method,
    url: &str,
    token: &Secret,
) -> reqwest::Result<reqwest::RequestBuilder> {
    let builder = client()?
        .request(method, url)
        .bearer_auth(token.expose())
        .header(reqwest::header::ACCEPT, "application/json");
    Ok(match provider {
        Provider::GitHub => builder.header("X-GitHub-Api-Version", "2022-11-28"),
        Provider::GitLab => builder,
    })
}

/// An error with what caused it (`error sending request` alone says nothing: the cause is the
/// refused connection, the certificate, the name that does not resolve…).
fn with_causes(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// Sends a request and reads its JSON, turning an error status into the service's message.
async fn send(builder: reqwest::RequestBuilder) -> Result<Value, String> {
    let response = builder.send().await.map_err(|e| with_causes(&e))?;
    let status = response.status();
    let text = response.text().await.map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status.is_success() {
        return Ok(value);
    }
    let message = value
        .get("message")
        .or_else(|| value.get("error_description"))
        .or_else(|| value.get("error"))
        .map(|m| match m {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_else(|| text.chars().take(300).collect());
    Err(format!("{status}: {message}"))
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Asks who owns `token`.
pub async fn verify(provider: Provider, host: &str, token: &Secret) -> Result<User, String> {
    let url = format!("{}/user", api_base(provider, host));
    let value =
        send(request(provider, reqwest::Method::GET, &url, token).map_err(|e| e.to_string())?)
            .await?;
    let login = match provider {
        Provider::GitHub => text(&value, "login"),
        Provider::GitLab => text(&value, "username"),
    };
    if login.is_empty() {
        return Err("the service did not say who the token belongs to".into());
    }
    Ok(User {
        login,
        name: text(&value, "name"),
    })
}

fn parse_repo(provider: Provider, value: &Value) -> RemoteRepo {
    match provider {
        Provider::GitHub => RemoteRepo {
            full_name: text(value, "full_name"),
            description: text(value, "description"),
            private: value
                .get("private")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            https_url: text(value, "clone_url"),
            ssh_url: text(value, "ssh_url"),
            web_url: text(value, "html_url"),
        },
        Provider::GitLab => RemoteRepo {
            full_name: text(value, "path_with_namespace"),
            description: text(value, "description"),
            private: text(value, "visibility") != "public",
            https_url: text(value, "http_url_to_repo"),
            ssh_url: text(value, "ssh_url_to_repo"),
            web_url: text(value, "web_url"),
        },
    }
}

/// The repositories the account can reach, most recently changed first.
pub async fn repositories(account: &Account, token: &Secret) -> Result<Vec<RemoteRepo>, String> {
    let base = api_base(account.provider, &account.address());
    let mut out = Vec::new();
    for page in 1..=MAX_PAGES {
        let url = match account.provider {
            Provider::GitHub => {
                format!("{base}/user/repos?per_page=100&sort=updated&page={page}")
            }
            Provider::GitLab => format!(
                "{base}/projects?membership=true&simple=true&per_page=100&order_by=last_activity_at&page={page}"
            ),
        };
        let value = send(
            request(account.provider, reqwest::Method::GET, &url, token)
                .map_err(|e| e.to_string())?,
        )
        .await?;
        let items = value.as_array().cloned().unwrap_or_default();
        let last = items.len() < 100;
        out.extend(items.iter().map(|v| parse_repo(account.provider, v)));
        if last {
            break;
        }
    }
    Ok(out)
}

/// Creates a repository of the account's own.
pub async fn create_repository(
    account: &Account,
    token: &Secret,
    name: &str,
    description: &str,
    private: bool,
) -> Result<RemoteRepo, String> {
    let base = api_base(account.provider, &account.address());
    let (url, body) = match account.provider {
        Provider::GitHub => (
            format!("{base}/user/repos"),
            json!({ "name": name, "description": description, "private": private }),
        ),
        Provider::GitLab => (
            format!("{base}/projects"),
            json!({
                "name": name,
                "description": description,
                "visibility": if private { "private" } else { "public" },
            }),
        ),
    };
    let value = send(
        request(account.provider, reqwest::Method::POST, &url, token)
            .map_err(|e| e.to_string())?
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_string()),
    )
    .await?;
    Ok(parse_repo(account.provider, &value))
}

/// Adds a public SSH key to the account.
pub async fn add_ssh_key(
    account: &Account,
    token: &Secret,
    title: &str,
    key: &str,
) -> Result<(), String> {
    let url = format!(
        "{}/user/keys",
        api_base(account.provider, &account.address())
    );
    send(
        request(account.provider, reqwest::Method::POST, &url, token)
            .map_err(|e| e.to_string())?
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(json!({ "title": title, "key": key.trim() }).to_string()),
    )
    .await
    .map(drop)
}

/// Reads an account's token from the keyring, off the window's thread.
pub async fn token(secrets: &Arc<dyn SecretStore>, account: &Account) -> Result<Secret, String> {
    let secrets = Arc::clone(secrets);
    let key = account.secret_key();
    let found = tokio::task::spawn_blocking(move || secrets.get(&key))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    found
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "the token is not in the system keyring: add the account again".into())
}

/// Runs `work` in the runtime and answers through a channel, waking the window.
pub fn spawn<T, F>(
    runtime: &tokio::runtime::Handle,
    waker: &Waker,
    work: F,
) -> oneshot::Receiver<Result<T, String>>
where
    T: Send + 'static,
    F: std::future::Future<Output = Result<T, String>> + Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    let waker = Arc::clone(waker);
    runtime.spawn(async move {
        let _ = tx.send(work.await);
        waker();
    });
    rx
}

/// A repository on a web host, read from a remote's URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebRepo {
    pub host: String,
    /// `owner/name` (or with groups), without `.git`.
    pub path: String,
    /// Served over plain HTTP (a company server without TLS), so its pages are too.
    pub http: bool,
}

impl WebRepo {
    /// From `https://host/owner/repo.git`, `git@host:owner/repo.git` or
    /// `ssh://git@host:22/owner/repo.git`. `None` for local paths.
    pub fn from_remote(url: &str) -> Option<Self> {
        let url = url.trim();
        let (host, path) = if let Some(rest) = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .or_else(|| url.strip_prefix("ssh://"))
            .or_else(|| url.strip_prefix("git://"))
        {
            let (authority, path) = rest.split_once('/')?;
            let host = authority.rsplit('@').next()?;
            // A port in ssh:// URLs is not the web's.
            let host = if url.starts_with("ssh://") {
                host.split(':').next()?
            } else {
                host
            };
            (host.to_owned(), path.to_owned())
        } else {
            // scp-like: [user@]host:path, but not C:\path.
            let (before, path) = url.split_once(':')?;
            if before.len() <= 1 || before.contains(['/', '\\']) {
                return None;
            }
            let host = before.rsplit('@').next()?;
            (host.to_owned(), path.to_owned())
        };
        let path = path
            .trim_matches('/')
            .trim_end_matches(".git")
            .trim_matches('/')
            .to_owned();
        if host.is_empty() || !path.contains('/') {
            return None;
        }
        Some(Self {
            host: host.to_lowercase(),
            path,
            http: url.starts_with("http://"),
        })
    }

    pub fn page(&self) -> String {
        let scheme = if self.http { "http" } else { "https" };
        format!("{scheme}://{}/{}", self.host, self.path)
    }

    /// The page that opens a pull request (merge request on GitLab) from `branch`.
    pub fn pull_request(&self, kind: HostKind, branch: &str) -> String {
        let branch = encode(branch);
        match kind {
            HostKind::GitHub => format!("{}/compare/{branch}?expand=1", self.page()),
            HostKind::GitLab => format!(
                "{}/-/merge_requests/new?merge_request%5Bsource_branch%5D={branch}",
                self.page()
            ),
            HostKind::Bitbucket => {
                format!("{}/pull-requests/new?source={branch}", self.page())
            }
        }
    }
}

/// What kind of service hosts a repository, for its web addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKind {
    GitHub,
    GitLab,
    Bitbucket,
}

impl HostKind {
    /// From the host name, or from an account on that host.
    pub fn guess(host: &str, accounts: &[Account]) -> Self {
        if let Some(account) = accounts.iter().find(|a| clean_host(&a.host) == host) {
            return match account.provider {
                Provider::GitHub => Self::GitHub,
                Provider::GitLab => Self::GitLab,
            };
        }
        if host.contains("gitlab") {
            Self::GitLab
        } else if host.contains("bitbucket") {
            Self::Bitbucket
        } else {
            Self::GitHub
        }
    }
}

/// Percent-encodes what can't go as it is in a URL's path or query.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// What git asks for over HTTPS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    User,
    Password,
}

/// A credentials question from git for a host: `Password for 'https://user@host': ` →
/// `(Password, host)`. `None` for anything else (an SSH passphrase…).
pub fn prompt_host(prompt: &str) -> Option<(Asked, String)> {
    let asked = if prompt.starts_with("Username for '") {
        Asked::User
    } else if prompt.starts_with("Password for '") {
        Asked::Password
    } else {
        return None;
    };
    let start = prompt.find('\'')?;
    let rest = &prompt[start + 1..];
    let end = rest.find('\'')?;
    let url = &rest[..end];
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split('/').next()?;
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?;
    (!host.is_empty()).then(|| (asked, host.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_become_web_pages() {
        for url in [
            "https://github.com/oscar-develop/thundergit.git",
            "https://oscar@github.com/oscar-develop/thundergit",
            "git@github.com:oscar-develop/thundergit.git",
            "ssh://git@github.com:22/oscar-develop/thundergit.git",
        ] {
            let web = WebRepo::from_remote(url).unwrap();
            assert_eq!(
                web.page(),
                "https://github.com/oscar-develop/thundergit",
                "{url}"
            );
        }
        let lab = WebRepo::from_remote("git@gitlab.com:group/sub/project.git").unwrap();
        assert_eq!(lab.path, "group/sub/project");
        assert_eq!(
            lab.pull_request(HostKind::GitLab, "feature/x"),
            "https://gitlab.com/group/sub/project/-/merge_requests/new?merge_request%5Bsource_branch%5D=feature/x"
        );
        assert_eq!(
            WebRepo::from_remote("https://github.com/o/r.git")
                .unwrap()
                .pull_request(HostKind::GitHub, "fix #1"),
            "https://github.com/o/r/compare/fix%20%231?expand=1"
        );
        assert_eq!(WebRepo::from_remote("C:\\repos\\bare.git"), None);
        assert_eq!(WebRepo::from_remote("/srv/git/repo.git"), None);
        assert_eq!(WebRepo::from_remote("../other"), None);
    }

    #[test]
    fn hosts_are_guessed() {
        assert_eq!(HostKind::guess("gitlab.example.com", &[]), HostKind::GitLab);
        assert_eq!(HostKind::guess("bitbucket.org", &[]), HostKind::Bitbucket);
        let account = Account {
            provider: Provider::GitLab,
            host: "git.example.com".into(),
            user: "u".into(),
            ..Account::default()
        };
        assert_eq!(
            HostKind::guess("git.example.com", &[account]),
            HostKind::GitLab
        );
        assert_eq!(
            api_base(Provider::GitHub, "github.com"),
            "https://api.github.com"
        );
        assert_eq!(
            api_base(Provider::GitHub, "https://ghe.corp/"),
            "https://ghe.corp/api/v3"
        );
        assert_eq!(
            api_base(Provider::GitLab, "gitlab.com"),
            "https://gitlab.com/api/v4"
        );
        // A company server without TLS keeps HTTP.
        assert_eq!(
            api_base(Provider::GitLab, "http://gitlab.corp.example/"),
            "http://gitlab.corp.example/api/v4"
        );
        assert_eq!(
            WebRepo::from_remote("http://gitlab.corp.example/team/app.git").map(|w| w.page()),
            Some("http://gitlab.corp.example/team/app".to_owned())
        );
    }

    #[test]
    fn credential_questions_name_their_host() {
        assert_eq!(
            prompt_host("Username for 'https://github.com': "),
            Some((Asked::User, "github.com".into()))
        );
        assert_eq!(
            prompt_host("Password for 'https://oscar@gitlab.com:443': "),
            Some((Asked::Password, "gitlab.com".into()))
        );
        assert_eq!(prompt_host("Enter passphrase for key 'C:/x/id': "), None);
        assert_eq!(prompt_host("Password: "), None);
    }
}
