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
use serde::Serialize;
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
/// How long a command waits for the OS keychain before it goes on without it.
pub const KEYCHAIN_WAIT: Duration = Duration::from_secs(5);

#[derive(thiserror::Error, Debug)]
pub enum StoreError {
    #[error(
        "Failed to find a config directory for the CLI: set `HOME`, or use an API key with `--key` or `BENCHER_API_KEY`"
    )]
    NoDir,
    #[error("Failed to read {path}: {err}")]
    Read { path: PathBuf, err: io::Error },
    #[error("Failed to parse the sign-in at {path}: {fault}")]
    Parse { path: PathBuf, fault: JsonFault },
    #[error("Failed to parse the sign-in in the keychain: {0}")]
    ParseKeychain(JsonFault),
    #[error("Failed to write {path}: {err}")]
    Write { path: PathBuf, err: io::Error },
    #[error("Failed to serialize a file of the CLI: {0}")]
    Serialize(serde_json::Error),
    #[error("Failed to lock {path}: {err}")]
    Lock { path: PathBuf, err: io::Error },
    #[error("Timed out waiting for another Bencher CLI that holds {0}")]
    LockTimeout(PathBuf),
    #[error("Failed to remove the old sign-in from the keychain: {0}")]
    Keychain(keyring_core::Error),
    #[error("The OS keychain did not answer within {} seconds", .0.as_secs_f32().ceil())]
    KeychainTimeout(Duration),
    #[error("Failed to start a thread to ask the OS keychain: {0}")]
    KeychainThread(io::Error),
    #[error("The OS keychain failed while the CLI asked it")]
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

/// Finds the OS keychain, if one answers. That is a call of the keychain too, so it can hang.
type OpenKeychain = Arc<dyn Fn() -> Option<Arc<CredentialStore>> + Send + Sync>;

/// A sign-in is in the keychain or in the file. The file has one only when the keychain did not take
/// it, so that one is the newer of the two.
pub struct Store {
    keychain: Option<OpenKeychain>,
    /// How long the store waits for an answer of the keychain.
    wait: Duration,
    dir: ConfigDir,
}

/// What the keychain did with a sign-in.
enum Taken {
    Kept,
    /// It took none, with the error if it can still have an older one.
    Refused(Option<StoreError>),
}

/// What a command finds that replaces or forgets the sign-in of a host.
pub struct Found {
    /// The sign-ins that are live at the server: the file can have one while the keychain still has
    /// one from before.
    pub sign_ins: Vec<SignIn>,
    /// Why each one that cannot be parsed was given up.
    pub broken: Vec<StoreError>,
    /// Why the store goes on without the keychain, which can still have a sign-in.
    pub unanswered: Option<StoreError>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("keychain", &self.keychain.is_some())
            .field("wait", &self.wait)
            .field("dir", &self.dir)
            .finish()
    }
}

/// The CLI's own directory, which only its user can open, or none if the user has no config
/// directory.
#[derive(Debug, Clone)]
pub struct ConfigDir(Option<PathBuf>);

/// Held while a run changes a file; dropping it releases the lock.
#[derive(Debug)]
pub struct Lock(#[expect(dead_code, reason = "held for its lock")] File);

impl Store {
    /// The OS keychain, which gets `wait` for each answer, and the user's config directory.
    pub fn new(wait: Duration) -> Self {
        Self {
            keychain: Some(Arc::new(keychain)),
            wait,
            dir: ConfigDir::new(),
        }
    }

    /// The sign-in for `host`: from the file, or else from the keychain, with an error if that does
    /// not answer.
    pub fn get(&self, host: &str) -> Result<Option<SignIn>, StoreError> {
        let in_file = self.read().map(|mut sign_ins| sign_ins.remove(host));
        if let Ok(Some(_)) = in_file {
            return in_file;
        }
        if let Some(secret) = self.secret(host)? {
            return serde_json::from_str(&secret)
                .map(Some)
                .map_err(|err| StoreError::ParseKeychain(err.into()));
        }
        in_file
    }

    /// Every sign-in for `host`, for a command that replaces or forgets them. What cannot be parsed
    /// is given up. The store does not ask a keychain again that did not answer, and one that did has
    /// the rest of the wait for the change. Hold [`Store::lock`] across it and the change.
    pub fn get_to_replace(&mut self, host: &str) -> Result<Found, StoreError> {
        let mut found = Found {
            sign_ins: Vec::new(),
            broken: Vec::new(),
            unanswered: None,
        };
        let asked = std::time::Instant::now();
        match self.secret(host) {
            Ok(Some(secret)) => match serde_json::from_str(&secret) {
                Ok(sign_in) => found.sign_ins.push(sign_in),
                Err(err) => found.broken.push(StoreError::ParseKeychain(err.into())),
            },
            Ok(None) => {},
            Err(err) => {
                self.keychain = None;
                found.unanswered = Some(err);
            },
        }
        self.wait = self.wait.saturating_sub(asked.elapsed());
        match self.read() {
            Ok(mut sign_ins) => found.sign_ins.extend(sign_ins.remove(host)),
            Err(err @ StoreError::Parse { .. }) => {
                self.write(&SignIns::new())?;
                found.broken.push(err);
            },
            Err(err) => return Err(err),
        }
        Ok(found)
    }

    /// Keep the sign-in for `host` in the keychain, or in the file if the keychain cannot take it.
    /// Returns why the keychain can then still have an older one: it did not answer, or it refused to
    /// forget that one. Hold [`Store::lock`] across a read and this write.
    pub fn set(&self, host: &str, sign_in: &SignIn) -> Result<Option<StoreError>, StoreError> {
        let secret = serde_json::to_string(sign_in).map_err(StoreError::Serialize)?;
        let keep = move |entry: &Entry| {
            if entry.set_password(&secret).is_ok() {
                Taken::Kept
            } else {
                // An old entry would sign the CLI in again once the file has none
                Taken::Refused(forget(entry).err())
            }
        };
        // By then the file has it, or the server has ended it
        let undo = |entry: &Entry| {
            let _ignored = forget(entry);
        };
        let can_have_old = match self.ask(host, keep, undo) {
            Ok(Some(Taken::Kept)) => return self.remove_from_file(host).map(|()| None),
            Ok(Some(Taken::Refused(err))) => err,
            Ok(None) => None,
            Err(err) => Some(err),
        };
        let mut sign_ins = self.read()?;
        sign_ins.insert(host.to_owned(), sign_in.clone());
        self.write(&sign_ins)?;
        Ok(can_have_old)
    }

    /// Forget the sign-in for `host`, wherever it is kept. The file forgets it also when the keychain
    /// does not. Hold [`Store::lock`] across it.
    pub fn delete(&self, host: &str) -> Result<(), StoreError> {
        self.remove_from_file(host)?;
        self.ask(host, forget, |_entry| ())?.unwrap_or(Ok(()))
    }

    /// The lock every change to a sign-in holds, shared by every run on this machine.
    pub async fn lock(&self) -> Result<Lock, StoreError> {
        self.dir.lock(LOCK).await
    }

    /// How long the keychain gets for each answer from now on.
    pub fn set_wait(&mut self, wait: Duration) {
        self.wait = wait;
    }

    /// What the keychain has for `host`, if it can be reached.
    fn secret(&self, host: &str) -> Result<Option<String>, StoreError> {
        let secret = self.ask(host, |entry| entry.get_password().ok(), |_entry| ())?;
        Ok(secret.flatten())
    }

    /// What `call` gives for the keychain's entry for `host`, or none if there is no keychain. It
    /// runs on a thread of its own, since a call of the keychain can hang and cannot be cancelled. A
    /// thread that outlives the wait ends with the process. If its call ends before that, `undo`
    /// takes back what nobody waits for any more.
    fn ask<T, C, U>(&self, host: &str, call: C, undo: U) -> Result<Option<T>, StoreError>
    where
        T: Send + 'static,
        C: FnOnce(&Entry) -> T + Send + 'static,
        U: FnOnce(&Entry) + Send + 'static,
    {
        let Some(keychain) = self.keychain.clone() else {
            return Ok(None);
        };
        let host = host.to_owned();
        // With no room in the channel, an answer that is sent is one that was received
        let (send, answer) = mpsc::sync_channel(0);
        let _asks = thread::Builder::new()
            .name("keychain".to_owned())
            .spawn(move || {
                let entry = keychain()
                    .and_then(|keychain| Entry::new_in_store(&keychain, SERVICE, &host).ok());
                let answer = entry.as_ref().map(call);
                if send.send(answer).is_err()
                    && let Some(entry) = &entry
                {
                    undo(entry);
                }
            })
            .map_err(StoreError::KeychainThread)?;
        answer.recv_timeout(self.wait).map_err(|err| match err {
            mpsc::RecvTimeoutError::Timeout => StoreError::KeychainTimeout(self.wait),
            mpsc::RecvTimeoutError::Disconnected => StoreError::KeychainFailed,
        })
    }

    fn read(&self) -> Result<SignIns, StoreError> {
        let Some(file) = self.dir.read(FILE)? else {
            return Ok(SignIns::new());
        };
        serde_json::from_slice(&file).map_err(|err| match self.dir.path(FILE) {
            Ok(path) => StoreError::Parse {
                path,
                fault: err.into(),
            },
            Err(no_dir) => no_dir,
        })
    }

    fn remove_from_file(&self, host: &str) -> Result<(), StoreError> {
        let mut sign_ins = self.read()?;
        if sign_ins.remove(host).is_some() {
            self.write(&sign_ins)?;
        }
        Ok(())
    }

    fn write(&self, sign_ins: &SignIns) -> Result<(), StoreError> {
        self.dir.write(FILE, sign_ins)
    }
}

impl ConfigDir {
    pub fn new() -> Self {
        Self::below(config_dir())
    }

    /// The CLI's directory below the user's config directory.
    pub fn below(dir: Option<PathBuf>) -> Self {
        Self(dir.map(|dir| dir.join(DIR)))
    }

    pub fn path(&self, file: &str) -> Result<PathBuf, StoreError> {
        self.dir().map(|dir| dir.join(file))
    }

    fn dir(&self) -> Result<&Path, StoreError> {
        self.0.as_deref().ok_or(StoreError::NoDir)
    }

    /// Wait for the lock on `file`, which the system releases when its holder ends.
    pub async fn lock(&self, file: &str) -> Result<Lock, StoreError> {
        let dir = self.dir()?;
        make_dir(dir)?;
        let path = dir.join(file);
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

    /// The content of `file`, if it is there.
    pub fn read(&self, file: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let Some(dir) = &self.0 else {
            return Ok(None);
        };
        let path = dir.join(file);
        match fs::read(&path) {
            Ok(content) => Ok(Some(content)),
            Err(err) => {
                if err.kind() == ErrorKind::NotFound {
                    Ok(None)
                } else {
                    Err(StoreError::Read { path, err })
                }
            },
        }
    }

    /// Replace `file` whole, so a reader never sees half of it.
    pub fn write<T>(&self, file: &str, content: &T) -> Result<(), StoreError>
    where
        T: Serialize,
    {
        let dir = self.dir()?;
        make_dir(dir)?;
        let path = dir.join(file);
        let partial = dir.join(format!("{file}.partial"));
        let json = serde_json::to_vec_pretty(content).map_err(StoreError::Serialize)?;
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

/// The directory, which only its user can open.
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
    use std::{any::Any, collections::HashMap, sync::atomic::Ordering};

    use keyring_core::{
        Error,
        api::{CredentialPersistence, CredentialStoreApi},
    };

    use super::*;
    use crate::auth::testing::{Fickle, mock_keychain};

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

    /// The wait for a keychain that does not answer.
    const SHORT: Duration = Duration::from_millis(200);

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

    impl Store {
        pub fn with(keychain: Option<Arc<CredentialStore>>, dir: Option<PathBuf>) -> Self {
            Self {
                keychain: keychain.map(|keychain| -> OpenKeychain {
                    Arc::new(move || Some(Arc::clone(&keychain)))
                }),
                wait: KEYCHAIN_WAIT,
                dir: ConfigDir::below(dir),
            }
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

    // A locked keychain can refuse the write and the delete. Kills a new sign-in that is lost with
    // that, one that the old entry hides, and one that says nothing of the old entry.
    #[test]
    fn a_keychain_that_keeps_its_old_entry_leaves_the_sign_in_to_the_file() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let (keychain, refuse) = Fickle::keychain();
        let store = Store::with(Some(keychain), Some(dir.path().to_owned()));
        store.set(HOST, &sign_in(ADA)).expect("Failed to set");
        refuse.set.store(true, Ordering::SeqCst);
        refuse.delete.store(true, Ordering::SeqCst);
        let kept = store.set(HOST, &sign_in(GRACE)).expect("Failed to set");
        assert!(matches!(kept, Some(StoreError::Keychain(_))), "{kept:?}");
        assert_eq!(
            store.get(HOST).expect("Failed to get"),
            Some(sign_in(GRACE))
        );
        // The next one ends both
        let mut store = store;
        let found = store.get_to_replace(HOST).expect("Failed to look");
        assert_eq!(found.sign_ins, [sign_in(ADA), sign_in(GRACE)]);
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
        let mut store = Store::with(Some(keychain), Some(dir.path().to_owned()));
        store.set(HOST, &sign_in(ADA)).expect("Failed to set");
        refuse.answer.store(true, Ordering::SeqCst);
        store.wait = SHORT;
        let started = std::time::Instant::now();
        assert!(
            matches!(store.get(HOST), Err(StoreError::KeychainTimeout(_))),
            "the keychain was waited for"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        refuse.answer.store(false, Ordering::SeqCst);
        store.wait = KEYCHAIN_WAIT;
        assert_eq!(store.get(HOST).expect("Failed to get"), Some(sign_in(ADA)));
    }

    // Kills a new sign-in that is lost since the keychain does not answer, one that an old entry of
    // the keychain hides when it answers again, and an old one that nobody ever ends at the server.
    #[test]
    fn a_keychain_that_never_answers_leaves_the_sign_in_to_the_file() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let (keychain, refuse) = Fickle::keychain();
        let store = || Store::with(Some(Arc::clone(&keychain)), Some(dir.path().to_owned()));
        store().set(HOST, &sign_in(ADA)).expect("Failed to set");
        refuse.answer.store(true, Ordering::SeqCst);

        let mut silent = store();
        silent.wait = SHORT;
        let started = std::time::Instant::now();
        let found = silent.get_to_replace(HOST).expect("Failed to look");
        assert!(matches!(
            found.unanswered,
            Some(StoreError::KeychainTimeout(_))
        ));
        assert_eq!(found.sign_ins, []);
        // It is not asked again
        silent.wait = Duration::from_mins(5);
        assert!(
            silent
                .set(HOST, &sign_in(GRACE))
                .expect("Failed to set")
                .is_none()
        );
        assert!(started.elapsed() < Duration::from_mins(1));
        assert_eq!(
            silent.get(HOST).expect("Failed to get"),
            Some(sign_in(GRACE))
        );

        refuse.answer.store(false, Ordering::SeqCst);
        assert_eq!(
            store().get(HOST).expect("Failed to get"),
            Some(sign_in(GRACE))
        );
        let mut store = store();
        let found = store.get_to_replace(HOST).expect("Failed to look");
        assert_eq!(found.sign_ins, [sign_in(ADA), sign_in(GRACE)]);
        store.delete(HOST).expect("Failed to delete");
        assert_eq!(store.get(HOST).expect("Failed to get"), None);
    }

    // Kills a sign-in that the keychain takes when the CLI has given up on it, and which the server
    // may have ended by then.
    #[test]
    fn a_keychain_that_answers_too_late_keeps_nothing() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let (keychain, refuse) = Fickle::keychain();
        let mut store = Store::with(Some(Arc::clone(&keychain)), Some(dir.path().to_owned()));
        let found = store.get_to_replace(HOST).expect("Failed to look");
        assert!(found.unanswered.is_none());
        refuse.answer.store(true, Ordering::SeqCst);
        store.wait = SHORT;
        assert!(matches!(
            store.set(HOST, &sign_in(ADA)),
            Ok(Some(StoreError::KeychainTimeout(_)))
        ));
        refuse.answer.store(false, Ordering::SeqCst);
        let started = std::time::Instant::now();
        while !refuse.deleted.load(Ordering::SeqCst) {
            assert!(
                started.elapsed() < Duration::from_mins(1),
                "the keychain keeps the sign-in"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let entry = Entry::new_in_store(&keychain, SERVICE, HOST).expect("Failed to make an entry");
        assert!(matches!(entry.get_password(), Err(Error::NoEntry)));
        assert_eq!(store.get(HOST).expect("Failed to get"), Some(sign_in(ADA)));
    }

    // Kills a change that a keychain gets the whole wait for again, after a slow read.
    #[test]
    fn a_change_has_what_the_read_left_of_the_wait() {
        const SLOW: Duration = Duration::from_millis(300);
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let (keychain, refuse) = Fickle::keychain();
        let mut store = Store::with(Some(keychain), Some(dir.path().to_owned()));
        refuse.answer.store(true, Ordering::SeqCst);
        store.wait = Duration::from_mins(1);
        let answers = thread::spawn(move || {
            thread::sleep(SLOW);
            refuse.answer.store(false, Ordering::SeqCst);
        });
        let found = store.get_to_replace(HOST).expect("Failed to look");
        answers.join().expect("The keychain failed");
        assert!(found.unanswered.is_none());
        assert!(
            store.wait <= Duration::from_mins(1).saturating_sub(SLOW),
            "{:?}",
            store.wait
        );
    }

    // Kills an ended sign-in that stays in the file since the keychain does not answer.
    #[test]
    fn the_file_forgets_without_the_keychain() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        Store::with(None, Some(dir.path().to_owned()))
            .set(HOST, &sign_in(ADA))
            .expect("Failed to set");
        let (keychain, refuse) = Fickle::keychain();
        refuse.answer.store(true, Ordering::SeqCst);
        let mut store = Store::with(Some(keychain), Some(dir.path().to_owned()));
        store.wait = SHORT;
        assert!(matches!(
            store.delete(HOST),
            Err(StoreError::KeychainTimeout(_))
        ));
        let file = fs::read_to_string(dir.path().join(DIR).join(FILE)).expect("No file");
        assert!(!file.contains(HOST), "{file}");
    }

    // Kills the macOS keychain: on macOS the store never opens the keychain, and keeps the
    // sign-in in the file only its user can read.
    #[cfg(unix)]
    #[test]
    fn macos_keeps_the_sign_in_in_the_file() {
        use std::{os::unix::fs::PermissionsExt as _, sync::atomic::AtomicBool};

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

        let mut store = Store::with(None, Some(dir.path().to_owned()));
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

        let found = store.get_to_replace(HOST).expect("Failed to replace");
        assert_eq!(found.sign_ins, []);
        assert_eq!(found.broken.len(), 1);
        for err in found.broken {
            assert!(!err.to_string().contains(TOKEN), "{err}");
        }
    }

    // Kills reading the file as text: bytes that are not UTF-8 are a parse error, which a command
    // that replaces the sign-in gives up.
    #[test]
    fn a_file_that_is_not_utf8_is_a_parse_error() {
        let dir = tempfile::tempdir().expect("Failed to make a directory");
        let mut store = Store::with(None, Some(dir.path().to_owned()));
        make_dir(&dir.path().join(DIR)).expect("Failed to make the directory");
        fs::write(dir.path().join(DIR).join(FILE), b"\xff\xfe\x00garbage")
            .expect("Failed to write");
        let err = store.get(HOST).expect_err("The file parsed");
        assert!(matches!(err, StoreError::Parse { .. }), "{err}");
        let found = store.get_to_replace(HOST).expect("Failed to replace");
        assert_eq!(found.sign_ins, []);
        assert_eq!(found.broken.len(), 1);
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
