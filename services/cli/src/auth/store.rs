//! Where the CLI keeps its sign-ins: the OS keychain (Windows Credential Manager or the Linux
//! Secret Service), or, on macOS and where no keychain answers, a file only its user can read.

use std::{
    collections::BTreeMap,
    env::consts::OS,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Write as _},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use keyring_core::{CredentialStore, Entry};
use serde_json::error::Category;
use tokio::time::Instant;

use super::SignIn;

/// The keychain service every sign-in is kept under, by its host.
const SERVICE: &str = "bencher";
const DIR: &str = "bencher";
const FILE: &str = "auth.json";
const LOCK: &str = "auth.lock";
/// How long a run waits for another to finish its refresh.
const LOCK_WAIT: Duration = Duration::from_secs(60);
const LOCK_POLL: Duration = Duration::from_millis(50);
/// How long a command that calls the API waits for the OS keychain before it goes on without it.
pub const KEYCHAIN_WAIT: Duration = Duration::from_secs(5);

#[derive(thiserror::Error, Debug)]
pub enum StoreError {
    #[error(
        "Failed to find a config directory for the sign-in: set `HOME`, or use an API key with `--key` or `BENCHER_API_KEY`"
    )]
    NoDir,
    #[error("Failed to read the sign-in at {path}: {err}")]
    Read { path: PathBuf, err: io::Error },
    #[error("Failed to parse the sign-in at {path}: {fault}")]
    Parse { path: PathBuf, fault: JsonFault },
    #[error("Failed to parse the sign-in in the keychain: {0}")]
    ParseKeychain(JsonFault),
    #[error("Failed to write the sign-in at {path}: {err}")]
    Write { path: PathBuf, err: io::Error },
    #[error("Failed to serialize the sign-in: {0}")]
    Serialize(serde_json::Error),
    #[error("Failed to lock the sign-in at {path}: {err}")]
    Lock { path: PathBuf, err: io::Error },
    #[error("Timed out waiting for another Bencher CLI to renew its sign-in at {0}")]
    LockTimeout(PathBuf),
    #[error("Failed to remove the old sign-in from the keychain, so the new one was not kept: {0}")]
    Keychain(keyring_core::Error),
    #[error("The OS keychain did not answer within {} seconds", .0.as_secs_f32())]
    KeychainTimeout(Duration),
    #[error("Failed to start a thread to read the OS keychain: {0}")]
    KeychainThread(io::Error),
    #[error("The OS keychain failed while it read the sign-in")]
    KeychainFailed,
}

impl StoreError {
    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::CliErrorCode;

        use crate::code::CliCode;
        match self {
            Self::NoDir => CliCode::Cli(CliErrorCode::ConfigDirMissing),
            Self::Read { .. }
            | Self::Parse { .. }
            | Self::ParseKeychain(..)
            | Self::Write { .. }
            | Self::Lock { .. }
            | Self::LockTimeout(..) => CliCode::Cli(CliErrorCode::SignInStoreFailed),
            Self::Serialize(..) | Self::KeychainThread(..) => {
                CliCode::Cli(CliErrorCode::CliInternalError)
            },
            Self::Keychain(..) | Self::KeychainTimeout(..) | Self::KeychainFailed => {
                CliCode::Cli(CliErrorCode::KeychainFailed)
            },
        }
    }
}

/// Where a sign-in failed to parse, without serde's message, which quotes the value it read and so
/// may hold a token.
#[derive(Debug, Clone, Copy)]
pub struct JsonFault {
    category: Category,
    line: usize,
    column: usize,
}

impl From<serde_json::Error> for JsonFault {
    fn from(err: serde_json::Error) -> Self {
        Self {
            category: err.classify(),
            line: err.line(),
            column: err.column(),
        }
    }
}

impl std::fmt::Display for JsonFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let fault = match self.category {
            Category::Io => "it could not be read",
            Category::Syntax => "it is not valid JSON",
            Category::Data => "it is not a sign-in",
            Category::Eof => "it ends early",
        };
        write!(f, "{fault} (line {}, column {})", self.line, self.column)
    }
}

/// The sign-ins, by host.
type SignIns = BTreeMap<String, SignIn>;

#[derive(Clone)]
pub struct Store {
    keychain: Option<Arc<CredentialStore>>,
    dir: Option<PathBuf>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("keychain", &self.keychain.is_some())
            .field("dir", &self.dir)
            .finish()
    }
}

/// Held while a run changes a sign-in; dropping it releases the lock.
#[derive(Debug)]
pub struct Lock(#[expect(dead_code, reason = "held for its lock")] File);

impl Store {
    /// The OS keychain, if one answers, and the user's config directory.
    pub fn new() -> Self {
        Self::with(keychain(), config_dir())
    }

    pub fn with(keychain: Option<Arc<CredentialStore>>, dir: Option<PathBuf>) -> Self {
        Self {
            keychain,
            dir: dir.map(|dir| dir.join(DIR)),
        }
    }

    /// The store, and the sign-in for `host`, for a command that calls the API. The OS keychain is
    /// found and read on a thread of its own, and one that has not answered within `wait` is
    /// passed over with an error.
    pub fn open_within(host: &str, wait: Duration) -> Result<(Self, Option<SignIn>), StoreError> {
        let host = host.to_owned();
        within(wait, move || {
            let store = Self::new();
            let sign_in = store.get(&host)?;
            Ok((store, sign_in))
        })
    }

    /// [`Store::get`], with an error if the keychain has not answered within `wait`.
    pub fn get_within(&self, host: &str, wait: Duration) -> Result<Option<SignIn>, StoreError> {
        let (store, host) = (self.clone(), host.to_owned());
        within(wait, move || store.get(&host))
    }

    /// The sign-in for `host`: from the keychain, or from the file where the keychain has none or
    /// cannot be reached.
    pub fn get(&self, host: &str) -> Result<Option<SignIn>, StoreError> {
        if let Some(secret) = self.entry(host).and_then(|entry| entry.get_password().ok()) {
            return serde_json::from_str(&secret)
                .map(Some)
                .map_err(|err| StoreError::ParseKeychain(err.into()));
        }
        Ok(self.read()?.remove(host))
    }

    /// The sign-in for `host`, for a command that replaces it: a keychain entry or a file that
    /// cannot be parsed is given up, and each error that gave one up is returned to warn of. Hold
    /// [`Store::lock`] across it and the change.
    pub fn get_to_replace(
        &self,
        host: &str,
    ) -> Result<(Option<SignIn>, Vec<StoreError>), StoreError> {
        let mut replaced = Vec::new();
        if let Some(entry) = self.entry(host)
            && let Ok(secret) = entry.get_password()
        {
            match serde_json::from_str(&secret) {
                Ok(sign_in) => return Ok((Some(sign_in), replaced)),
                Err(err) => {
                    forget(&entry)?;
                    replaced.push(StoreError::ParseKeychain(err.into()));
                },
            }
        }
        match self.read() {
            Ok(mut sign_ins) => Ok((sign_ins.remove(host), replaced)),
            Err(err @ StoreError::Parse { .. }) => {
                self.write(&SignIns::new())?;
                replaced.push(err);
                Ok((None, replaced))
            },
            Err(err) => Err(err),
        }
    }

    /// Keep the sign-in for `host` in the keychain, or in the file if the keychain cannot take it.
    /// Hold [`Store::lock`] across a read and this write.
    pub fn set(&self, host: &str, sign_in: &SignIn) -> Result<(), StoreError> {
        let secret = serde_json::to_string(sign_in).map_err(StoreError::Serialize)?;
        if let Some(entry) = self.entry(host) {
            if entry.set_password(&secret).is_ok() {
                return self.remove_from_file(host);
            }
            // A keychain entry is read before the file, so an old one would hide this sign-in.
            forget(&entry)?;
        }
        let mut sign_ins = self.read()?;
        sign_ins.insert(host.to_owned(), sign_in.clone());
        self.write(&sign_ins)
    }

    /// Forget the sign-in for `host`, wherever it is kept. Hold [`Store::lock`] across it.
    pub fn delete(&self, host: &str) -> Result<(), StoreError> {
        if let Some(entry) = self.entry(host) {
            forget(&entry)?;
        }
        self.remove_from_file(host)
    }

    /// The lock every change to a sign-in holds, shared by every run on this machine.
    pub async fn lock(&self) -> Result<Lock, StoreError> {
        let dir = self.dir()?;
        make_dir(dir)?;
        let path = dir.join(LOCK);
        let file = private_file().open(&path).map_err(|err| StoreError::Lock {
            path: path.clone(),
            err,
        })?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Lock(file)),
                Err(fs::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(StoreError::LockTimeout(path));
                    }
                    tokio::time::sleep(LOCK_POLL).await;
                },
                Err(fs::TryLockError::Error(err)) => return Err(StoreError::Lock { path, err }),
            }
        }
    }

    fn entry(&self, host: &str) -> Option<Entry> {
        self.keychain
            .as_ref()
            .and_then(|keychain| Entry::new_in_store(keychain, SERVICE, host).ok())
    }

    fn dir(&self) -> Result<&Path, StoreError> {
        self.dir.as_deref().ok_or(StoreError::NoDir)
    }

    fn read(&self) -> Result<SignIns, StoreError> {
        let Some(dir) = self.dir.as_deref() else {
            return Ok(SignIns::new());
        };
        let path = dir.join(FILE);
        match fs::read(&path) {
            Ok(file) => serde_json::from_slice(&file).map_err(|err| StoreError::Parse {
                path,
                fault: err.into(),
            }),
            Err(err) => {
                if err.kind() == ErrorKind::NotFound {
                    Ok(SignIns::new())
                } else {
                    Err(StoreError::Read { path, err })
                }
            },
        }
    }

    fn remove_from_file(&self, host: &str) -> Result<(), StoreError> {
        let mut sign_ins = self.read()?;
        if sign_ins.remove(host).is_some() {
            self.write(&sign_ins)?;
        }
        Ok(())
    }

    /// Replace the file whole, so a reader never sees half of it.
    fn write(&self, sign_ins: &SignIns) -> Result<(), StoreError> {
        let dir = self.dir()?;
        make_dir(dir)?;
        let path = dir.join(FILE);
        let partial = dir.join(format!("{FILE}.partial"));
        let json = serde_json::to_vec_pretty(sign_ins).map_err(StoreError::Serialize)?;
        let written = private_file()
            .truncate(true)
            .open(&partial)
            .and_then(|mut file| {
                file.write_all(&json)?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&partial, &path));
        written.map_err(|err| StoreError::Write { path, err })
    }
}

/// Remove a keychain entry, if there is one.
fn forget(entry: &Entry) -> Result<(), StoreError> {
    match entry.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(err) => Err(StoreError::Keychain(err)),
    }
}

/// Run `read` on a thread of its own, and wait at most `wait` for it. A keychain call cannot be
/// cancelled, so a thread that outlives the wait ends with the process.
fn within<T, F>(wait: Duration, read: F) -> Result<T, StoreError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, StoreError> + Send + 'static,
{
    let (send, answer) = mpsc::sync_channel(1);
    let _reader = thread::Builder::new()
        .name("keychain".to_owned())
        .spawn(move || send.send(read()))
        .map_err(StoreError::KeychainThread)?;
    match answer.recv_timeout(wait) {
        Ok(read) => read,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(StoreError::KeychainTimeout(wait)),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(StoreError::KeychainFailed),
    }
}

/// A file only its user can read or write.
fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.create(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

/// The directory of the sign-in, which only its user can open.
fn make_dir(dir: &Path) -> Result<(), StoreError> {
    let made = fs::create_dir_all(dir);
    #[cfg(unix)]
    let made = made.and_then(|()| {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
    });
    made.map_err(|err| StoreError::Write {
        path: dir.to_owned(),
        err,
    })
}

/// The user's config directory: `%LOCALAPPDATA%` on Windows, which never roams to another
/// machine, and `$XDG_CONFIG_HOME` or `~/.config` elsewhere.
fn config_dir() -> Option<PathBuf> {
    let absolute = |var| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if cfg!(windows) {
        absolute("LOCALAPPDATA")
    } else {
        absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config")))
    }
}

/// The OS keychain, if one answers: none on macOS, whose keychain asks the user again for each
/// new build of the CLI, so its sign-ins are kept in the file.
fn keychain() -> Option<Arc<CredentialStore>> {
    keychain_on(OS, native_keychain)
}

/// The keychain `open` finds, on `os` as [`std::env::consts::OS`] names it.
fn keychain_on(
    os: &str,
    open: impl FnOnce() -> Option<Arc<CredentialStore>>,
) -> Option<Arc<CredentialStore>> {
    if os == "macos" { None } else { open() }
}

#[cfg(target_os = "windows")]
fn native_keychain() -> Option<Arc<CredentialStore>> {
    let keychain: Arc<CredentialStore> = windows_native_keyring_store::Store::new().ok()?;
    Some(keychain)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn native_keychain() -> Option<Arc<CredentialStore>> {
    let keychain: Arc<CredentialStore> = zbus_secret_service_keyring_store::Store::new().ok()?;
    Some(keychain)
}

#[cfg(not(any(target_os = "windows", all(unix, not(target_os = "macos")))))]
fn native_keychain() -> Option<Arc<CredentialStore>> {
    None
}

#[cfg(test)]
mod tests {
    use std::{
        any::Any,
        collections::HashMap,
        sync::atomic::{AtomicBool, Ordering},
    };

    use keyring_core::{
        Credential, Error,
        api::{CredentialApi, CredentialPersistence, CredentialStoreApi},
        mock,
    };

    use super::*;

    const HOST: &str = "https://api.bencher.example";
    const OTHER_HOST: &str = "https://other.bencher.example";

    fn sign_in(user: &str) -> SignIn {
        serde_json::from_value(serde_json::json!({
            "access_token": "bencher_oauth_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh",
            "refresh_token": "bencher_refresh_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh",
            "expires_at": 1_800_000_000,
            "scope": "user",
            "user": user,
        }))
        .expect("Invalid sign-in")
    }

    const ADA: &str = "6c1f0a52-5b1d-4f6a-9c8e-0b1d2e3f4a5b";
    const GRACE: &str = "7d2a1b63-6c2e-4a7b-8d9f-1c2e3f4a5b6c";

    /// A keychain that cannot be reached, as with no Secret Service on the bus.
    #[derive(Debug)]
    struct Unreachable;

    impl CredentialStoreApi for Unreachable {
        fn vendor(&self) -> String {
            "unreachable".to_owned()
        }

        fn id(&self) -> String {
            "unreachable".to_owned()
        }

        fn build(
            &self,
            _service: &str,
            _user: &str,
            _modifiers: Option<&HashMap<&str, &str>>,
        ) -> keyring_core::Result<Entry> {
            Err(Error::NoStorageAccess(Box::new(io::Error::other(
                "no Secret Service",
            ))))
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn persistence(&self) -> CredentialPersistence {
            CredentialPersistence::UntilDelete
        }
    }

    fn mock_keychain() -> Arc<CredentialStore> {
        mock::Store::new().expect("Failed to make a mock keychain")
    }

    /// What a [`Fickle`] keychain refuses.
    #[derive(Debug, Default)]
    struct Rules {
        set: AtomicBool,
        delete: AtomicBool,
        answer: AtomicBool,
    }

    /// A mock keychain that can refuse writes, refuse deletes, or never answer at all.
    #[derive(Debug)]
    struct Fickle {
        inner: Arc<CredentialStore>,
        refuse: Arc<Rules>,
    }

    impl Fickle {
        /// The keychain, and the rules that change what it refuses.
        fn keychain() -> (Arc<CredentialStore>, Arc<Rules>) {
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

    // Kills a stale keychain entry winning: a keychain that reads but refuses a write gives up
    // its old entry before the sign-in goes to the file, so the next read is the new sign-in.
    #[test]
    fn a_refused_keychain_write_drops_the_old_entry() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let (keychain, refuse) = Fickle::keychain();
        let store = Store::with(Some(keychain), Some(dir.path().to_owned()));
        store.set(HOST, &sign_in(ADA)).expect("Failed to set");
        refuse.set.store(true, Ordering::SeqCst);
        store.set(HOST, &sign_in(GRACE)).expect("Failed to set");
        assert!(
            dir.path().join(DIR).join(FILE).exists(),
            "no file was written"
        );
        assert_eq!(
            store.get(HOST).expect("Failed to get"),
            Some(sign_in(GRACE))
        );
    }

    // A keychain that refuses the write and the delete keeps its entry, so the write fails and
    // no file is written beside it that a read would never reach.
    #[test]
    fn a_keychain_that_keeps_its_old_entry_fails_the_write() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let (keychain, refuse) = Fickle::keychain();
        let store = Store::with(Some(keychain), Some(dir.path().to_owned()));
        store.set(HOST, &sign_in(ADA)).expect("Failed to set");
        refuse.set.store(true, Ordering::SeqCst);
        refuse.delete.store(true, Ordering::SeqCst);
        assert!(
            store.set(HOST, &sign_in(GRACE)).is_err(),
            "the write passed"
        );
        assert!(
            !dir.path().join(DIR).join(FILE).exists(),
            "a file was written"
        );
        assert_eq!(store.get(HOST).expect("Failed to get"), Some(sign_in(ADA)));
    }

    #[test]
    fn keychain_keeps_the_sign_in_and_no_file() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let store = Store::with(Some(mock_keychain()), Some(dir.path().to_owned()));
        store.set(HOST, &sign_in(ADA)).expect("Failed to set");
        assert_eq!(store.get(HOST).expect("Failed to get"), Some(sign_in(ADA)));
        assert!(
            !dir.path().join(DIR).join(FILE).exists(),
            "a file was written"
        );
        store.delete(HOST).expect("Failed to delete");
        assert_eq!(store.get(HOST).expect("Failed to get"), None);
    }

    #[test]
    fn unreachable_keychain_falls_back_to_the_file() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let keychain: Arc<CredentialStore> = Arc::new(Unreachable);
        let store = Store::with(Some(keychain), Some(dir.path().to_owned()));
        store.set(HOST, &sign_in(ADA)).expect("Failed to set");
        assert!(
            dir.path().join(DIR).join(FILE).exists(),
            "no file was written"
        );
        assert_eq!(store.get(HOST).expect("Failed to get"), Some(sign_in(ADA)));
    }

    #[test]
    fn each_host_keeps_its_own_sign_in() {
        for keychain in [Some(mock_keychain()), None] {
            let dir = tempfile::tempdir().expect("Failed to make a directory");
            let store = Store::with(keychain, Some(dir.path().to_owned()));
            store.set(HOST, &sign_in(ADA)).expect("Failed to set");
            store
                .set(OTHER_HOST, &sign_in(GRACE))
                .expect("Failed to set");
            store.delete(HOST).expect("Failed to delete");
            assert_eq!(store.get(HOST).expect("Failed to get"), None);
            assert_eq!(
                store.get(OTHER_HOST).expect("Failed to get"),
                Some(sign_in(GRACE))
            );
        }
    }

    // A sign-in moved into a keychain that answers again leaves the file.
    #[test]
    fn keychain_write_clears_the_file() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        Store::with(None, Some(dir.path().to_owned()))
            .set(HOST, &sign_in(ADA))
            .expect("Failed to set");
        let store = Store::with(Some(mock_keychain()), Some(dir.path().to_owned()));
        store.set(HOST, &sign_in(GRACE)).expect("Failed to set");
        let file = fs::read_to_string(dir.path().join(DIR).join(FILE)).expect("No file");
        assert!(!file.contains(HOST), "{file}");
        assert_eq!(
            store.get(HOST).expect("Failed to get"),
            Some(sign_in(GRACE))
        );
    }

    // A keychain that never answers, as a locked Secret Service may not, is passed over after the
    // wait, and read again once it answers.
    #[test]
    fn a_keychain_that_never_answers_is_passed_over() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let (keychain, refuse) = Fickle::keychain();
        let store = Store::with(Some(keychain), Some(dir.path().to_owned()));
        store.set(HOST, &sign_in(ADA)).expect("Failed to set");
        refuse.answer.store(true, Ordering::SeqCst);
        let wait = Duration::from_millis(200);
        let started = std::time::Instant::now();
        assert!(
            matches!(
                store.get_within(HOST, wait),
                Err(StoreError::KeychainTimeout(_))
            ),
            "the keychain was waited for"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        refuse.answer.store(false, Ordering::SeqCst);
        assert_eq!(
            store.get_within(HOST, wait).expect("Failed to get"),
            Some(sign_in(ADA))
        );
    }

    // Kills the macOS keychain: on macOS the store never opens the keychain, and keeps the
    // sign-in in the file only its user can read.
    #[cfg(unix)]
    #[test]
    fn macos_keeps_the_sign_in_in_the_file() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let keychain = mock_keychain();
        let opened = AtomicBool::new(false);
        let store = Store::with(
            keychain_on("macos", || {
                opened.store(true, Ordering::SeqCst);
                Some(Arc::clone(&keychain))
            }),
            Some(dir.path().to_owned()),
        );
        store.set(HOST, &sign_in(ADA)).expect("Failed to set");
        assert!(!opened.load(Ordering::SeqCst), "the keychain was opened");
        assert!(
            matches!(
                Entry::new_in_store(&keychain, SERVICE, HOST)
                    .expect("Failed to make an entry")
                    .get_password(),
                Err(Error::NoEntry)
            ),
            "the keychain was written"
        );
        assert_eq!(store.get(HOST).expect("Failed to get"), Some(sign_in(ADA)));
        let mode = |path: &Path| fs::metadata(path).expect("Missing").permissions().mode() & 0o777;
        assert_eq!(mode(&dir.path().join(DIR)), 0o700);
        assert_eq!(mode(&dir.path().join(DIR).join(FILE)), 0o600);
    }

    // Windows and Linux keep the sign-in in the keychain, and write no file.
    #[test]
    fn windows_and_linux_keep_the_keychain() {
        for os in ["windows", "linux"] {
            let dir = tempfile::tempdir().expect("Failed to make a directory");
            let keychain = mock_keychain();
            let store = Store::with(
                keychain_on(os, || Some(Arc::clone(&keychain))),
                Some(dir.path().to_owned()),
            );
            store.set(HOST, &sign_in(ADA)).expect("Failed to set");
            assert!(
                !dir.path().join(DIR).join(FILE).exists(),
                "{os}: a file was written"
            );
            assert!(
                Entry::new_in_store(&keychain, SERVICE, HOST)
                    .expect("Failed to make an entry")
                    .get_password()
                    .is_ok(),
                "{os}: the keychain was not written"
            );
        }
    }

    // Kills a parse error that quotes the stored JSON: a token where the sign-in goes is never in
    // the error, from the keychain or from the file, nor in the errors a replace warns of.
    #[test]
    fn a_parse_error_never_shows_the_sign_in() {
        const TOKEN: &str = "bencher_oauth_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let keychain = mock_keychain();
        Entry::new_in_store(&keychain, SERVICE, HOST)
            .expect("Failed to make an entry")
            .set_password(&format!("\"{TOKEN}\""))
            .expect("Failed to set");
        let store = Store::with(Some(keychain), Some(dir.path().to_owned()));
        let err = store.get(HOST).expect_err("The keychain entry parsed");
        assert!(matches!(err, StoreError::ParseKeychain(_)), "{err}");
        assert!(!err.to_string().contains(TOKEN), "{err}");

        let store = Store::with(None, Some(dir.path().to_owned()));
        make_dir(&dir.path().join(DIR)).expect("Failed to make the directory");
        fs::write(
            dir.path().join(DIR).join(FILE),
            format!("{{\"{HOST}\": \"{TOKEN}\"}}"),
        )
        .expect("Failed to write");
        let err = store.get(HOST).expect_err("The file parsed");
        assert!(matches!(err, StoreError::Parse { .. }), "{err}");
        assert!(!err.to_string().contains(TOKEN), "{err}");
        assert!(err.to_string().contains("line 1"), "{err}");

        let (kept, replaced) = store.get_to_replace(HOST).expect("Failed to replace");
        assert_eq!(kept, None);
        assert_eq!(replaced.len(), 1);
        for err in replaced {
            assert!(!err.to_string().contains(TOKEN), "{err}");
        }
    }

    // Kills reading the file as text: bytes that are not UTF-8 are a parse error, which a command
    // that replaces the sign-in gives up.
    #[test]
    fn a_file_that_is_not_utf8_is_a_parse_error() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let store = Store::with(None, Some(dir.path().to_owned()));
        make_dir(&dir.path().join(DIR)).expect("Failed to make the directory");
        fs::write(dir.path().join(DIR).join(FILE), b"\xff\xfe\x00garbage")
            .expect("Failed to write");
        let err = store.get(HOST).expect_err("The file parsed");
        assert!(matches!(err, StoreError::Parse { .. }), "{err}");
        let (kept, replaced) = store.get_to_replace(HOST).expect("Failed to replace");
        assert_eq!(kept, None);
        assert_eq!(replaced.len(), 1);
        store.set(HOST, &sign_in(ADA)).expect("Failed to set");
        assert_eq!(store.get(HOST).expect("Failed to get"), Some(sign_in(ADA)));
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_only_the_users() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let store = Store::with(None, Some(dir.path().to_owned()));
        store.set(HOST, &sign_in(ADA)).expect("Failed to set");
        let mode = |path: &Path| fs::metadata(path).expect("Missing").permissions().mode() & 0o777;
        assert_eq!(mode(&dir.path().join(DIR)), 0o700);
        assert_eq!(mode(&dir.path().join(DIR).join(FILE)), 0o600);
    }
}
