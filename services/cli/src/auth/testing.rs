//! What the tests of the sign-in share: a keychain that can refuse, and a server whose grants a test can
//! count.

use std::{
    any::Any,
    collections::{BTreeSet, HashMap},
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use bencher_client::BencherClient;
use keyring_core::{
    Credential, CredentialStore, Entry, Error,
    api::{CredentialApi, CredentialPersistence, CredentialStoreApi},
    mock,
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    task::JoinSet,
};

use super::{SignIn, Store, oauth::Tokens};

const USER: &str = "6c1f0a52-5b1d-4f6a-9c8e-0b1d2e3f4a5b";

/// A server that says who signed in, and that ends grants. Each grant has a number.
pub struct Server {
    client: BencherClient,
    grants: Arc<Mutex<Grants>>,
    _serves: JoinSet<()>,
}

#[derive(Default)]
struct Grants {
    live: BTreeSet<usize>,
    /// How many times somebody asked for the end of one.
    asked: usize,
}

impl Server {
    /// A server that fails the first `fails` times that it has to end a grant.
    pub async fn start(fails: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        let grants = Arc::<Mutex<Grants>>::default();
        let kept = Arc::clone(&grants);
        let mut serves = JoinSet::new();
        serves.spawn(async move {
            loop {
                let (mut stream, _addr) = listener.accept().await.unwrap();
                let request = read(&mut stream).await;
                let is_revoked = request.starts_with("POST /oauth/revoke ");
                let status = if is_revoked {
                    kept.lock().unwrap().end(&request, fails)
                } else {
                    200
                };
                let user = serde_json::json!({
                    "uuid": USER,
                    "name": "Ada",
                    "slug": "ada",
                    "email": "ada@example.com",
                    "admin": false,
                    "locked": false,
                });
                let body = user.to_string();
                let answer = format!(
                    "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        Self {
            client: BencherClient::builder().host(host.parse().unwrap()).build(),
            grants,
            _serves: serves,
        }
    }

    pub fn client(&self) -> &BencherClient {
        &self.client
    }

    /// The nth grant, as a sign-in.
    pub fn sign_in(&self, nth: usize) -> SignIn {
        self.tokens(nth)
            .into_sign_in(USER.parse().unwrap(), 0)
            .unwrap()
    }

    /// The nth grant, as the server answers a code with it.
    pub fn tokens(&self, nth: usize) -> Tokens {
        self.grants.lock().unwrap().live.insert(nth);
        serde_json::from_value(serde_json::json!({
            "access_token": format!("bencher_oauth_{nth:030}"),
            "refresh_token": refresh_token(nth),
            "expires_in": 3600,
            "scope": "user",
            "user": USER,
        }))
        .unwrap()
    }

    /// The grants that nobody has ended.
    pub fn live(&self) -> Vec<usize> {
        self.grants.lock().unwrap().live.iter().copied().collect()
    }

    pub fn asked(&self) -> usize {
        self.grants.lock().unwrap().asked
    }
}

impl Grants {
    fn end(&mut self, request: &str, fails: usize) -> u16 {
        self.asked += 1;
        if self.asked <= fails {
            return 503;
        }
        self.live
            .retain(|nth| !request.contains(&refresh_token(*nth)));
        200
    }
}

pub fn refresh_token(nth: usize) -> String {
    format!("bencher_refresh_{nth:030}")
}

/// A request, whose body is a form if it has one.
async fn read(stream: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let is_whole = |request: &[u8]| {
        let end: &[u8] = if request.starts_with(b"GET ") {
            b"\r\n\r\n"
        } else {
            b"client_id=bencher_cli"
        };
        request.ends_with(end)
    };
    while !is_whole(&request) {
        assert_ne!(stream.read_buf(&mut request).await.unwrap(), 0);
    }
    String::from_utf8(request).unwrap()
}

/// A machine whose keychain has the first grant of a server, and whose file has the second, since the
/// keychain has refused it.
pub struct Machine {
    keychain: Arc<CredentialStore>,
    rules: Arc<Rules>,
    dir: tempfile::TempDir,
}

impl Machine {
    pub fn with_two_sign_ins(server: &Server, host: &str) -> Self {
        let (keychain, rules) = Fickle::keychain();
        let machine = Self {
            keychain,
            rules,
            dir: tempfile::tempdir().unwrap(),
        };
        for (nth, refuses) in [(1, false), (2, true)] {
            machine.refuse(refuses);
            let _refusal = machine.store().set(host, &server.sign_in(nth)).unwrap();
        }
        machine
    }

    /// Whether the keychain refuses every change.
    pub fn refuse(&self, refuses: bool) {
        self.rules.set.store(refuses, Ordering::SeqCst);
        self.rules.delete.store(refuses, Ordering::SeqCst);
    }

    pub fn store(&self) -> Store {
        let keychain = Arc::clone(&self.keychain);
        Store::with(Some(keychain), Some(self.dir.path().to_owned()))
    }
}

pub fn mock_keychain() -> Arc<CredentialStore> {
    mock::Store::new().expect("Failed to make a mock keychain")
}

/// What a [`Fickle`] keychain refuses.
#[derive(Debug, Default)]
pub struct Rules {
    pub set: AtomicBool,
    pub delete: AtomicBool,
    pub answer: AtomicBool,
    /// Whether an entry was deleted.
    pub deleted: AtomicBool,
}

/// A mock keychain that can refuse writes, refuse deletes, or never answer at all.
#[derive(Debug)]
pub struct Fickle {
    inner: Arc<CredentialStore>,
    refuse: Arc<Rules>,
}

impl Fickle {
    /// The keychain, and the rules that change what it refuses.
    pub fn keychain() -> (Arc<CredentialStore>, Arc<Rules>) {
        let refuse = Arc::<Rules>::default();
        let keychain = Arc::new(Self {
            inner: mock_keychain(),
            refuse: Arc::clone(&refuse),
        });
        (keychain, refuse)
    }
}

#[derive(Debug)]
struct FickleCred {
    inner: Entry,
    refuse: Arc<Rules>,
}

fn refused() -> Error {
    Error::NoStorageAccess(Box::new(io::Error::other("refused")))
}

impl FickleCred {
    fn wait_to_answer(&self) {
        while self.refuse.answer.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl CredentialApi for FickleCred {
    fn set_secret(&self, secret: &[u8]) -> keyring_core::Result<()> {
        self.wait_to_answer();
        if self.refuse.set.load(Ordering::SeqCst) {
            return Err(refused());
        }
        self.inner.set_secret(secret)
    }

    fn get_secret(&self) -> keyring_core::Result<Vec<u8>> {
        self.wait_to_answer();
        self.inner.get_secret()
    }

    fn delete_credential(&self) -> keyring_core::Result<()> {
        self.wait_to_answer();
        if self.refuse.delete.load(Ordering::SeqCst) {
            return Err(refused());
        }
        self.refuse.deleted.store(true, Ordering::SeqCst);
        self.inner.delete_credential()
    }

    fn get_credential(&self) -> keyring_core::Result<Option<Arc<Credential>>> {
        Ok(None)
    }

    fn get_specifiers(&self) -> Option<(String, String)> {
        self.inner.get_specifiers()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl CredentialStoreApi for Fickle {
    fn vendor(&self) -> String {
        "fickle".to_owned()
    }

    fn id(&self) -> String {
        "fickle".to_owned()
    }

    fn build(
        &self,
        service: &str,
        user: &str,
        modifiers: Option<&HashMap<&str, &str>>,
    ) -> keyring_core::Result<Entry> {
        let inner = self.inner.build(service, user, modifiers)?;
        Ok(Entry::new_with_credential(Arc::new(FickleCred {
            inner,
            refuse: Arc::clone(&self.refuse),
        })))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn persistence(&self) -> CredentialPersistence {
        CredentialPersistence::UntilDelete
    }
}
