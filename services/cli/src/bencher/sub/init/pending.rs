//! The requests that wait for an approval, in a file beside the sign-in. Any later run on this
//! machine can go on with one.

use bencher_json::{DateTime, OAuthAuthorizationUuid, OAuthCode, ProjectResourceId, RepositoryUrl};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use url::Url;

use super::Checkout;
use crate::{
    auth::{ConfigDir, StoreError, now, store::Lock},
    cli_eprintln,
};

const FILE: &str = "init.json";
/// Held for each read and change of the file, and never for a request or a wait.
const LOCK: &str = "init.lock";
/// The most requests that the file keeps.
const MAX_REQUESTS: usize = 32;
/// The most codes that the file keeps of requests that are gone.
const MAX_SPENT: usize = 64;
/// How long after its end the request of another repository stays, in seconds.
const KEEP: i64 = 24 * 60 * 60;

/// A request that waits for an approval, with what the exchange of its code needs. It has no
/// `Debug`, since the verifier and the state are secrets.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRequest {
    pub host: String,
    pub repository: Option<RepositoryUrl>,
    /// The root of the checkout.
    pub root: String,
    /// The project that the command named.
    pub project: Option<ProjectResourceId>,
    pub request: OAuthAuthorizationUuid,
    pub approve_url: Url,
    pub redirect_uri: String,
    pub state: String,
    pub verifier: String,
    /// Whether every answer names the server, since the server says so.
    pub iss_supported: bool,
    /// The end of the request as the server last said it, in seconds since the Unix epoch, or when it
    /// was made until the server has said it. A press can move it while no run looks.
    pub expires_at: i64,
    /// Whether a run has opened the page.
    pub opened: bool,
    /// The SHA-256 of each code that was sent. A code that is sent twice revokes its sign-in.
    pub sent: Vec<String>,
}

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingFile {
    requests: Vec<PendingRequest>,
    /// The codes that were sent for requests which are gone, the newest last.
    spent: Vec<String>,
}

pub struct PendingRequests {
    dir: ConfigDir,
}

impl PendingRequest {
    /// Whether it is for the checkout's repository, or for its root if it has no remote.
    pub fn is_of(&self, host: &str, checkout: &Checkout) -> bool {
        let repository = |url: &RepositoryUrl| url.key();
        self.host == host
            && match (&self.repository, checkout.repository()) {
                (Some(own), Some(other)) => repository(own) == repository(other),
                (None, None) => self.root == checkout.root_name(),
                (Some(_), None) | (None, Some(_)) => false,
            }
    }

    /// Whether the code was sent for it.
    pub fn has_sent(&self, code: &str) -> bool {
        self.sent.contains(&hash(code.trim()))
    }

    fn has_key_of(&self, other: &Self) -> bool {
        self.host == other.host
            && self.project == other.project
            && match (&self.repository, &other.repository) {
                (Some(own), Some(other)) => own.key() == other.key(),
                (None, None) => self.root == other.root,
                (Some(_), None) | (None, Some(_)) => false,
            }
    }
}

impl PendingRequests {
    pub fn new() -> Self {
        Self {
            dir: ConfigDir::new(),
        }
    }

    /// Wait until no other run asks for a new request with the same key, so that 2 runs at once
    /// start 1. Each key has a lock of its own, since the server of another one can be slow.
    pub async fn lock_start(
        &self,
        host: &str,
        checkout: &Checkout,
        project: Option<&ProjectResourceId>,
    ) -> Result<Lock, StoreError> {
        let of = checkout.repository().map_or_else(
            || checkout.root_name(),
            |repository| repository.key().to_string(),
        );
        let project = project.map_or_default(ToString::to_string);
        let key = hash(&[host, &of, &project].join("\n"));
        let key = key.get(..16).unwrap_or(&key);
        self.dir.lock(&format!("init.start.{key}.lock")).await
    }

    /// Every request, the newest one last.
    pub async fn all(&self) -> Result<Vec<PendingRequest>, StoreError> {
        self.change(|file| file.requests.clone()).await
    }

    /// Whether the code was sent for a request that is gone.
    pub async fn is_spent(&self, code: &str) -> Result<bool, StoreError> {
        let code = hash(code.trim());
        self.change(|file| file.spent.contains(&code)).await
    }

    /// Keep a new request in place of the one for the same project of the same repository.
    pub async fn insert(&self, request: PendingRequest) -> Result<(), StoreError> {
        let now = now();
        self.change(|PendingFile { requests, .. }| {
            requests.retain(|other| {
                !other.has_key_of(&request) && other.expires_at.saturating_add(KEEP) >= now
            });
            requests.push(request);
            let excess = requests.len().saturating_sub(MAX_REQUESTS);
            requests.drain(..excess);
        })
        .await
    }

    pub async fn remove(&self, request: OAuthAuthorizationUuid) -> Result<(), StoreError> {
        self.change(|file| file.requests.retain(|other| other.request != request))
            .await
    }

    /// The server says that the request is open until `end`. Without it in the file no code would
    /// go to the server, so it goes back when it is gone, below the newer ones.
    pub async fn keep_open(
        &self,
        request: &PendingRequest,
        end: DateTime,
    ) -> Result<(), StoreError> {
        let expires_at = end.timestamp();
        self.change(|PendingFile { requests, .. }| {
            if let Some(own) = requests
                .iter_mut()
                .find(|other| other.request == request.request)
            {
                own.expires_at = expires_at;
            } else {
                let request = PendingRequest {
                    expires_at,
                    ..request.clone()
                };
                requests.insert(0, request);
            }
        })
        .await
    }

    pub async fn set_opened(&self, request: OAuthAuthorizationUuid) -> Result<(), StoreError> {
        self.change(|file| {
            for other in &mut file.requests {
                other.opened |= other.request == request;
            }
        })
        .await
    }

    /// Whether this run is the one that sends the code: the first that asks, while the request
    /// still waits.
    pub async fn claim_code(
        &self,
        request: OAuthAuthorizationUuid,
        code: &OAuthCode,
    ) -> Result<bool, StoreError> {
        let hash = hash(code.as_ref());
        self.change(|PendingFile { requests, spent }| {
            requests
                .iter_mut()
                .find(|other| other.request == request)
                .filter(|other| !other.sent.contains(&hash) && !spent.contains(&hash))
                .is_some_and(|other| {
                    other.sent.push(hash);
                    true
                })
        })
        .await
    }

    /// Read the file, change it, and write it if that made a difference. The codes of a request that
    /// goes stay. A file that cannot be parsed is replaced, and never quoted, since it can hold a
    /// verifier.
    async fn change<F, T>(&self, change: F) -> Result<T, StoreError>
    where
        F: FnOnce(&mut PendingFile) -> T,
    {
        let _lock = self.dir.lock(LOCK).await?;
        let content = self.dir.read(FILE)?;
        let parsed = content
            .as_deref()
            .map(serde_json::from_slice::<PendingFile>)
            .transpose();
        let is_broken = parsed.is_err();
        if is_broken {
            let path = self.dir.path(FILE)?;
            cli_eprintln!(
                "Warning: {} is not a file of setups that wait. The CLI replaced it.",
                path.display()
            );
        }
        let mut file = parsed.ok().flatten().unwrap_or_default();
        let before = file.clone();
        let changed = change(&mut file);
        if is_broken || file != before {
            let PendingFile { requests, spent } = &mut file;
            for gone in before.requests {
                if requests.iter().all(|own| own.request != gone.request) {
                    spent.extend(gone.sent);
                }
            }
            let excess = spent.len().saturating_sub(MAX_SPENT);
            spent.drain(..excess);
            self.dir.write(FILE, &file)?;
        }
        Ok(changed)
    }
}

/// The SHA-256 of a text, in hexadecimal.
fn hash(text: &str) -> String {
    use std::fmt::Write as _;
    let hash = Sha256::digest(text.as_bytes());
    hash.iter().fold(String::new(), |mut hex, byte| {
        let _infallible = write!(hex, "{byte:02x}");
        hex
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use bencher_json::{OAuthAuthorizationUuid, OAuthCode};
    use serde_json::json;

    use super::{Checkout, FILE, KEEP, MAX_REQUESTS, MAX_SPENT, PendingRequest, PendingRequests};
    use crate::auth::{ConfigDir, StoreError, now};

    fn requests(directory: &Path) -> PendingRequests {
        PendingRequests {
            dir: ConfigDir::below(Some(directory.to_owned())),
        }
    }

    fn request(repository: &str) -> PendingRequest {
        PendingRequest {
            host: "https://api.bencher.example".to_owned(),
            repository: Some(repository.parse().unwrap()),
            root: "/home/ada/widgets".to_owned(),
            project: None,
            request: OAuthAuthorizationUuid::new(),
            approve_url: "https://bencher.example/auth/authorize".parse().unwrap(),
            redirect_uri: "http://127.0.0.1:53682/callback".to_owned(),
            state: "state".to_owned(),
            verifier: "verifier".to_owned(),
            iss_supported: false,
            expires_at: now(),
            opened: false,
            sent: Vec::new(),
        }
    }

    async fn kept(requests: &PendingRequests) -> Vec<OAuthAuthorizationUuid> {
        let kept = requests.all().await.unwrap();
        kept.iter().map(|request| request.request).collect()
    }

    // Kills a file that grows with each repository, and a request that is dropped too early.
    #[tokio::test]
    async fn old_requests_go_and_the_newest_stay() {
        let directory = tempfile::tempdir().unwrap();
        let requests = requests(directory.path());
        let mut old = request("https://github.com/acme/old");
        old.expires_at = now() - KEEP - 60;
        requests.insert(old.clone()).await.unwrap();
        // It can still be open at the server, and only another one takes it out
        assert_eq!(kept(&requests).await, [old.request]);
        let mut late = request("https://github.com/acme/late");
        late.expires_at = now() - KEEP + 60;
        requests.insert(late.clone()).await.unwrap();
        assert_eq!(kept(&requests).await, [late.request]);

        let mut newest = Vec::new();
        for number in 0..MAX_REQUESTS {
            let request = request(&format!("https://github.com/acme/widgets{number}"));
            newest.push(request.request);
            requests.insert(request).await.unwrap();
        }
        assert_eq!(kept(&requests).await, newest);
    }

    // Kills 2 requests for 1 project, and 1 request for 2 of them, for 2 repositories, for 2 hosts,
    // or for 2 checkouts with no remote.
    #[tokio::test]
    async fn a_request_takes_the_place_of_the_one_with_its_key() {
        let directory = tempfile::tempdir().unwrap();
        let requests = requests(directory.path());
        let first = request("https://github.com/acme/widgets");
        let new = |change: fn(&mut PendingRequest)| {
            let mut request = PendingRequest {
                request: OAuthAuthorizationUuid::new(),
                ..first.clone()
            };
            change(&mut request);
            request
        };
        let others = [
            new(|_| ()),
            new(|request| request.project = Some("parser".parse().unwrap())),
            new(|request| request.host = "https://other.bencher.example".to_owned()),
            new(|request| request.repository = None),
            new(|request| {
                request.repository = None;
                request.root = "/home/ada/other".to_owned();
            }),
        ];
        requests.insert(first.clone()).await.unwrap();
        for request in &others {
            requests.insert(request.clone()).await.unwrap();
        }
        assert_eq!(kept(&requests).await, others.map(|request| request.request));
        // GitHub ignores case
        let mut same = new(|_| ());
        same.repository = Some("https://github.com/Acme/Widgets".parse().unwrap());
        requests.insert(same.clone()).await.unwrap();
        assert_eq!(kept(&requests).await.len(), 5);
        assert_eq!(kept(&requests).await.last(), Some(&same.request));
    }

    // GitHub ignores case. Kills a request that its own checkout does not find, and one that the
    // checkout of another repository, or one with no remote, does.
    #[test]
    fn a_request_is_of_the_checkouts_of_its_repository() {
        let checkout = |repository: Option<&str>| {
            let repositories = repository.map(|url| json!({ "repository": url, "remotes": [] }));
            let proposal = json!({
                "repositories": repositories.as_slice(),
                "name": "widgets",
                "workflow_projects": [],
            });
            Checkout {
                root: "/home/ada/widgets".into(),
                proposal: serde_json::from_value(proposal).unwrap(),
                default_branches: Vec::new(),
            }
        };
        let request = request("https://github.com/acme/widgets");
        for (repository, is_of) in [
            (Some("https://github.com/acme/widgets"), true),
            (Some("https://github.com/Acme/Widgets"), true),
            (Some("https://github.com/acme/other"), false),
            (None, false),
        ] {
            let checkout = checkout(repository);
            assert_eq!(request.is_of(&request.host, &checkout), is_of);
            assert!(!request.is_of("https://other.bencher.example", &checkout));
        }
    }

    // Kills a code that 2 runs send, one that is sent again, and one of a request that is done.
    #[tokio::test]
    async fn a_code_is_claimed_once() {
        let directory = tempfile::tempdir().unwrap();
        let requests = requests(directory.path());
        let request = request("https://github.com/acme/widgets");
        requests.insert(request.clone()).await.unwrap();
        let [first, second] = [
            "aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh",
            "0fGhaB3xY9mN2pQ7rS4tU8vW1zK5jL",
        ]
        .map(|code| format!("bencher_code_{code}").parse::<OAuthCode>().unwrap());
        for (code, is_first) in [(&first, true), (&first, false), (&second, true)] {
            let claimed = requests.claim_code(request.request, code).await.unwrap();
            assert_eq!(claimed, is_first);
        }
        let file = directory.path().join("bencher").join(FILE);
        let file = std::fs::read_to_string(file).unwrap();
        assert!(!file.contains(first.as_ref()), "{file}");
        requests.remove(request.request).await.unwrap();
        let code: OAuthCode = "bencher_code_zK5jL0fGhaB3xY9mN2pQ7rS4tU8vW1"
            .parse()
            .unwrap();
        assert!(!requests.claim_code(request.request, &code).await.unwrap());

        // Nor for another request, once its own is gone
        let other = PendingRequest {
            request: OAuthAuthorizationUuid::new(),
            ..request
        };
        requests.insert(other.clone()).await.unwrap();
        assert!(!requests.claim_code(other.request, &first).await.unwrap());
        assert!(requests.claim_code(other.request, &code).await.unwrap());
        for (sent, is_spent) in [(&first, true), (&second, true), (&code, false)] {
            let sent: &str = sent.as_ref();
            // As a person pastes it
            for sent in [sent, &format!(" {sent}\n")] {
                assert_eq!(requests.is_spent(sent).await.unwrap(), is_spent, "{sent:?}");
            }
        }
    }

    // Kills a file that grows with each code.
    #[tokio::test]
    async fn the_oldest_codes_go() {
        let directory = tempfile::tempdir().unwrap();
        let requests = requests(directory.path());
        for number in 0..=MAX_SPENT {
            let mut request = request("https://github.com/acme/widgets");
            request.sent.push(super::hash(&number.to_string()));
            requests.insert(request).await.unwrap();
        }
        let last = requests.all().await.unwrap().pop().unwrap();
        requests.remove(last.request).await.unwrap();
        for (number, is_spent) in [(0, false), (1, true), (MAX_SPENT, true)] {
            let spent = requests.is_spent(&number.to_string()).await.unwrap();
            assert_eq!(spent, is_spent, "{number}");
        }
    }

    // Kills an error about a sign-in that the person does not have.
    #[tokio::test]
    async fn an_error_names_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let no_directory = directory.path().join("file");
        std::fs::write(&no_directory, "").unwrap();
        let error = |directory: &Path| {
            let requests = requests(directory);
            async move { requests.all().await.err().unwrap().to_string() }
        };
        let write = error(&no_directory).await;
        std::fs::create_dir_all(directory.path().join("bencher").join(FILE)).unwrap();
        let read = error(directory.path()).await;
        let timeout = StoreError::LockTimeout("/bencher/init.lock".into()).to_string();
        for (error, name) in [
            (write, "/file/bencher"),
            (read, "/bencher/init.json"),
            (timeout, "/bencher/init.lock"),
        ] {
            assert!(error.contains(name), "{error}");
            assert!(!error.contains("sign-in"), "{error}");
        }
    }
}
