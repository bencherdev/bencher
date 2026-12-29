//! Locks by key, which hold no memory for a key that nothing uses.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

/// One lock for each key in use.
#[derive(Debug, Clone)]
pub(crate) struct Locks<K> {
    locks: Arc<Mutex<HashMap<K, Weak<RwLock<()>>>>>,
}

impl<K> Default for Locks<K> {
    fn default() -> Self {
        Self {
            locks: Arc::default(),
        }
    }
}

impl<K: Clone + Eq + Hash> Locks<K> {
    /// Shares the key's lock, once nothing holds it alone.
    pub async fn share(&self, key: &K) -> OwnedRwLockReadGuard<()> {
        self.lock(key).read_owned().await
    }

    /// Takes the key's lock alone, once nothing else holds it.
    pub async fn alone(&self, key: &K) -> OwnedRwLockWriteGuard<()> {
        self.lock(key).write_owned().await
    }

    /// Takes the key's lock alone, unless something holds it.
    pub fn take(&self, key: &K) -> Option<OwnedRwLockWriteGuard<()>> {
        self.lock(key).try_write_owned().ok()
    }

    fn lock(&self, key: &K) -> Arc<RwLock<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(lock) = locks.get(key).and_then(Weak::upgrade) {
            return lock;
        }
        locks.retain(|_key, lock| lock.strong_count() > 0);
        let lock = Arc::new(RwLock::new(()));
        locks.insert(key.clone(), Arc::downgrade(&lock));
        lock
    }
}

#[cfg(test)]
mod tests {
    use futures::FutureExt as _;

    use super::Locks;

    /// A key's holders share its lock. One takes it alone only once nothing holds it, and a
    /// holder that comes then waits. A key that nothing uses takes no memory.
    #[tokio::test]
    async fn a_lock_is_taken_alone_once_nothing_holds_it() {
        let locks = Locks::default();
        let key = 1;

        let first = locks.share(&key).await;
        let second = locks.share(&key).await;
        assert!(locks.take(&2).is_some(), "another key");
        drop(first);
        assert!(locks.take(&key).is_none(), "the second holds it");
        drop(second);

        let alone = locks.take(&key).expect("nothing holds it");
        let mut share = Box::pin(locks.share(&key));
        let mut next = Box::pin(locks.alone(&key));
        assert!((&mut share).now_or_never().is_none(), "one has it alone");
        assert!((&mut next).now_or_never().is_none(), "one has it alone");
        drop(alone);
        drop(share.await);
        drop(next.await);

        let other = locks.share(&3).await;
        assert_eq!(locks.locks.lock().unwrap().len(), 1);
        drop(other);
    }
}
