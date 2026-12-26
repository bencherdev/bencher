//! Memory for upload part buffers, one pool for every request.
//!
//! A request takes a part's worth from the pool before it fills a part, and
//! the part gives it back once it is stored or has failed. A request that finds
//! too little free waits, so its client slows.
//!
//! A request that waits leaves its bytes unread, and those can fill the window of its HTTP/2
//! connection, so that no byte reaches the parts that the connection's other requests fill.
//! So an owner's share of the pool is no cap: no request waits while the pool has room for it.
//! Once requests wait, those of the owners within their shares go first, and a part is
//! recalled for a request that waits when
//!
//! - it got no byte for [`RECALL_AFTER`], or for [`SWAP_AFTER`] when both have one owner, or
//! - it did not fill within [`RECALL_AFTER`], and its owner is past its share while the owner
//!   of the one that waits is not.
//!
//! A recalled part loses its buffer and none of its bytes: they go to storage, and the part
//! goes on from them with its next buffer. So no upload fails because others wait. Only a
//! part that does not fill within [`FILL_DEADLINE`] fails its request.

use std::collections::{BTreeMap, HashMap};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bencher_json::OrganizationUuid;
use futures::future::{Either, select};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::metrics;

/// The pool counts in KiB, so that a part of the largest size still fits in one take.
const KIB: u64 = 1024;

/// Owners whose whole shares fill the pool: each has a quarter of it.
const SHARES: u32 = 4;

/// Longest a part may hold its buffer while it fills from the request body, and longest a
/// recalled part waits for its next byte.
pub(crate) const FILL_DEADLINE: Duration = Duration::from_mins(5);

/// Longest a part keeps its buffer from a request that waits for it, while it gets no byte
/// or its owner is past its share.
pub(crate) const RECALL_AFTER: Duration = Duration::from_secs(30);

/// Longest a part that gets no byte keeps its buffer from another request of its owner. It is
/// short because that request's unread bytes may be what keeps the part's own from arriving.
const SWAP_AFTER: Duration = Duration::from_secs(1);

/// How often a request that waits looks for a part to recall.
const RECALL_EVERY: Duration = Duration::from_secs(1);

pub(crate) struct BufferPool {
    state: Arc<Mutex<State>>,
}

/// Whose share of the pool an upload's part buffers come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UploadOwner {
    Organization(OrganizationUuid),
    /// All unclaimed organizations together
    Unclaimed,
}

/// A part's memory in the pool, given back when dropped.
///
/// While its request waits, it is the part's place in the queue.
pub(crate) struct Buffer {
    state: Arc<Mutex<State>>,
    owner: UploadOwner,
    id: u64,
    wake: Arc<Notify>,
}

/// How a part's wait for its next bytes ended.
pub(crate) enum Waited<T> {
    Arrived(T),
    /// The part must give its buffer to a request that waits.
    Recalled,
    /// The part did not fill within [`FILL_DEADLINE`].
    Stalled,
}

struct State {
    /// The pool's size in KiB
    capacity: u32,
    /// Each owner's share of the pool, in KiB
    share: u32,
    /// The owners with a part that waits or holds a buffer
    owners: HashMap<UploadOwner, Parts>,
    /// The next part's ID, which gives the parts the order they came in
    next_id: u64,
}

/// One owner's parts, by ID.
#[derive(Default)]
struct Parts {
    waiting: BTreeMap<u64, Waiting>,
    holding: BTreeMap<u64, Holding>,
}

struct Waiting {
    kib: u32,
    since: Instant,
    /// Tells the request that its part holds a buffer
    wake: Arc<Notify>,
}

struct Holding {
    kib: u32,
    phase: Phase,
    /// Tells the request that its part is recalled
    wake: Arc<Notify>,
}

#[derive(Clone, Copy)]
enum Phase {
    /// The part needs bytes of the request body.
    Filling { since: Instant, last_byte: Instant },
    /// The part's bytes are on their way to or from storage.
    Moving,
    /// The part gives its buffer back for a part of `waiting`, once its bytes are in storage.
    Recalled { waiting: UploadOwner },
}

impl BufferPool {
    /// A pool of `max_upload_memory` bytes, raised to one part of `part_size` bytes.
    ///
    /// A share holds at least one part, so a pool under [`SHARES`] parts has room for fewer
    /// whole shares, and in a pool under two parts no owner is ever past its share.
    pub(crate) fn new(max_upload_memory: u64, part_size: u64) -> Self {
        let part = kib(part_size);
        let capacity = kib(max_upload_memory).max(part);
        Self {
            state: Arc::new(Mutex::new(State {
                capacity,
                share: capacity.saturating_div(SHARES).max(part),
                owners: HashMap::new(),
                next_id: 0,
            })),
        }
    }

    /// Takes a buffer for a part of `part_size` bytes, and waits while the pool has too
    /// little free. A part larger than the pool takes all of it.
    pub(crate) async fn take(&self, owner: UploadOwner, part_size: u64) -> Buffer {
        let buffer = self.queue(owner, part_size);
        while tokio::time::timeout(RECALL_EVERY, buffer.wake.notified())
            .await
            .is_err()
        {
            lock(&self.state).recall_for(owner);
        }
        buffer
    }

    fn queue(&self, owner: UploadOwner, part_size: u64) -> Buffer {
        let mut state = lock(&self.state);
        let id = state.next_id;
        state.next_id += 1;
        let wake = Arc::new(Notify::new());
        let part = Waiting {
            kib: kib(part_size).min(state.capacity),
            since: Instant::now(),
            wake: Arc::clone(&wake),
        };
        let parts = state.owners.entry(owner).or_default();
        parts.waiting.insert(id, part);
        state.grant();
        Buffer {
            state: Arc::clone(&self.state),
            owner,
            id,
            wake,
        }
    }
}

impl Buffer {
    /// Waits for the part's next bytes for as long as the part may keep its buffer.
    pub(crate) async fn wait_for<F>(&self, bytes: F) -> Waited<F::Output>
    where
        F: Future + Unpin,
    {
        let Some(Phase::Filling { since, .. }) = self.with_phase(|phase| *phase) else {
            return Waited::Recalled;
        };
        let recalled = tokio::time::timeout_at(since + FILL_DEADLINE, self.wake.notified());
        match select(pin!(recalled), bytes).await {
            Either::Left((Ok(()), _bytes)) => Waited::Recalled,
            Either::Left((Err(_elapsed), _bytes)) => Waited::Stalled,
            Either::Right((bytes, _recalled)) => Waited::Arrived(bytes),
        }
    }

    /// Notes that the part got bytes of the request body. Its limits start with the first.
    pub(crate) fn got_bytes(&self) {
        let now = Instant::now();
        self.with_phase(|phase| {
            let since = match *phase {
                Phase::Filling { since, .. } => since,
                Phase::Moving => now,
                Phase::Recalled { .. } => return,
            };
            *phase = Phase::Filling {
                since,
                last_byte: now,
            };
        });
    }

    /// Notes that the part's bytes are on their way to storage.
    pub(crate) fn moves(&self) {
        self.with_phase(|phase| {
            if let Phase::Filling { .. } = phase {
                *phase = Phase::Moving;
            }
        });
    }

    fn with_phase<T>(&self, f: impl FnOnce(&mut Phase) -> T) -> Option<T> {
        let mut state = lock(&self.state);
        let parts = state.owners.get_mut(&self.owner)?;
        let part = parts.holding.get_mut(&self.id)?;
        Some(f(&mut part.phase))
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        lock(&self.state).remove(self.owner, self.id);
    }
}

impl State {
    /// Gives buffers to the parts that wait while the next one fits: the first of those that
    /// stay within their owners' shares, or else the first of all.
    fn grant(&mut self) {
        loop {
            let held: u32 = self.owners.values().map(Parts::held).sum();
            let share = self.share;
            let next = self
                .owners
                .values_mut()
                .filter_map(|parts| {
                    let (&id, &Waiting { kib, .. }) = parts.waiting.first_key_value()?;
                    Some(((!parts.has_share_for(kib, share), id), parts))
                })
                .min_by_key(|&(rank, _)| rank);
            let Some((_rank, parts)) = next else {
                return;
            };
            let Some(first) = parts.waiting.first_entry() else {
                return;
            };
            if first.get().kib > self.capacity - held {
                return;
            }
            let (id, Waiting { kib, since, wake }) = first.remove_entry();
            metrics::buffer_taken(since.elapsed());
            wake.notify_one();
            let phase = Phase::Moving;
            parts.holding.insert(id, Holding { kib, phase, wake });
        }
    }

    /// Recalls the part that fills longest of those that must give their buffers to the first
    /// of the owner's parts that wait.
    ///
    /// None is recalled while a part of the owner, or one recalled for it, is on its way to
    /// storage, since that one gives its buffer back by itself.
    fn recall_for(&mut self, owner: UploadOwner) {
        let share = self.share;
        let Some(parts) = self.owners.get(&owner) else {
            return;
        };
        let Some((_id, first)) = parts.waiting.first_key_value() else {
            return;
        };
        let has_share = parts.has_share_for(first.kib, share);
        let gives_back = |(holder, parts): (&UploadOwner, &Parts)| {
            parts.holding.values().any(|part| match part.phase {
                Phase::Filling { .. } => false,
                Phase::Moving => *holder == owner,
                Phase::Recalled { waiting } => waiting == owner,
            })
        };
        if self.owners.iter().any(gives_back) {
            return;
        }
        let longest = self
            .owners
            .iter_mut()
            .flat_map(|(holder, parts)| {
                let filling = parts.filling();
                let quiet = if *holder == owner {
                    SWAP_AFTER
                } else {
                    RECALL_AFTER
                };
                parts.holding.values_mut().filter_map(move |part| {
                    let Phase::Filling { since, last_byte } = part.phase else {
                        return None;
                    };
                    let silent = last_byte.elapsed() >= quiet;
                    let past_share = filling - part.kib >= share;
                    let slow = since.elapsed() >= RECALL_AFTER;
                    (silent || (has_share && past_share && slow)).then_some((since, part))
                })
            })
            .min_by_key(|&(since, _)| since);
        if let Some((_since, part)) = longest {
            part.phase = Phase::Recalled { waiting: owner };
            part.wake.notify_one();
        }
    }

    fn remove(&mut self, owner: UploadOwner, id: u64) {
        if let Some(parts) = self.owners.get_mut(&owner) {
            parts.waiting.remove(&id);
            if parts.holding.remove(&id).is_some() {
                metrics::buffer_released();
            }
            if parts.waiting.is_empty() && parts.holding.is_empty() {
                self.owners.remove(&owner);
            }
        }
        self.grant();
    }
}

impl Parts {
    /// Whether the owner stays within its share with a part of `kib` more. The first part
    /// always does, however large it is.
    fn has_share_for(&self, kib: u32, share: u32) -> bool {
        self.holding.is_empty() || kib <= share.saturating_sub(self.held())
    }

    fn held(&self) -> u32 {
        self.holding.values().map(|part| part.kib).sum()
    }

    /// The KiB of the parts that need bytes of a request body.
    fn filling(&self) -> u32 {
        let filling = self.holding.values().filter(|part| part.is_filling());
        filling.map(|part| part.kib).sum()
    }
}

impl Holding {
    fn is_filling(&self) -> bool {
        matches!(self.phase, Phase::Filling { .. })
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn kib(bytes: u64) -> u32 {
    u32::try_from(bytes.div_ceil(KIB)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use futures::FutureExt as _;
    use futures::future::{Either, join, join_all, select};

    use super::{Buffer, BufferPool, KIB, RECALL_AFTER, UploadOwner, Waited, lock};

    /// A session keeps the part size it started with, so its parts can be larger than the
    /// shares, and than the whole pool, of a server that was started again with less memory.
    #[tokio::test]
    async fn a_part_larger_than_its_share_or_the_pool_gets_a_buffer() {
        let pool = BufferPool::new(8 * KIB, KIB);

        for part in [3 * KIB, 9 * KIB] {
            let taken = pool.take(UploadOwner::Unclaimed, part).now_or_never();
            assert!(taken.is_some(), "a part of {part} bytes waits");
        }
    }

    /// An owner's first part is within its share however large it is, so the parts of an
    /// owner past its share make room for it.
    #[tokio::test(start_paused = true)]
    async fn a_part_larger_than_its_share_gets_the_buffers_of_smaller_ones() {
        let pool = BufferPool::new(4 * KIB, KIB);
        let small = join_all([(); 4].map(|()| pool.take(organization(1), KIB))).await;
        let large = pin!(pool.take(organization(2), 2 * KIB));

        let ended = select(join_all(small.into_iter().map(trickle)), large).await;

        assert!(matches!(ended, Either::Right(_)), "the large part waits");
    }

    /// Of the parts that must make room, the one that fills longest is recalled, and just it,
    /// however long its bytes take to reach storage.
    #[tokio::test(start_paused = true)]
    async fn the_part_that_fills_longest_makes_room() {
        let pool = BufferPool::new(2 * KIB, KIB);
        let newer = pool.take(organization(1), KIB).await;
        let older = pool.take(organization(1), KIB).await;
        older.got_bytes();
        tokio::time::sleep(Duration::from_secs(1)).await;
        newer.got_bytes();
        tokio::time::sleep(Duration::from_mins(1)).await;

        let makes_room = async {
            let waited = older.wait_for(pending::<()>()).await;
            assert!(matches!(waited, Waited::Recalled));
            // A frame that was on its way when the part was recalled
            older.got_bytes();
            older.moves();
            tokio::time::sleep(Duration::from_secs(10)).await;
            drop(older);
        };
        let (_buffer, ()) = tokio::join!(pool.take(organization(2), KIB), makes_room);

        let waited = newer.wait_for(ready(())).await;
        assert!(matches!(waited, Waited::Arrived(())));
    }

    /// The parts of an owner within its share go ahead of those that wait longer, but whose
    /// owner is past its share.
    #[tokio::test(start_paused = true)]
    async fn an_owner_within_its_share_goes_first() {
        let pool = BufferPool::new(4 * KIB, KIB);
        let past_share = [(); 8].map(|()| async {
            trickle(pool.take(organization(1), KIB).await).await;
        });
        let within = pin!(async {
            tokio::time::sleep(RECALL_AFTER).await;
            tokio::time::timeout(Duration::from_secs(2), pool.take(organization(2), KIB)).await
        });

        let Either::Right((taken, _)) = select(join_all(past_share), within).await else {
            panic!("the parts reached their deadline");
        };

        assert!(taken.is_ok(), "the part waits behind the others");
    }

    /// An owner past its share gets no buffer from another, though that one is past its share
    /// too.
    #[tokio::test(start_paused = true)]
    async fn an_owner_past_its_share_takes_no_buffer_from_another() {
        let pool = BufferPool::new(4 * KIB, KIB);
        let held = [1, 1, 2, 2].map(|n| pool.take(organization(n), KIB));
        let held = join_all(join_all(held).await.into_iter().map(trickle));
        let waits = pin!(pool.take(organization(2), KIB));

        let ended = tokio::time::timeout(Duration::from_mins(4), select(held, waits)).await;

        assert!(ended.is_err(), "a part gave its buffer away");
    }

    /// A part that trickles makes room for another owner's request, though a part of its own
    /// owner is on its way to storage.
    #[tokio::test(start_paused = true)]
    async fn a_part_on_its_way_to_storage_stops_no_recall_for_another_owner() {
        let pool = BufferPool::new(4 * KIB, KIB);
        let stored = pool.take(organization(1), KIB).await;
        stored.got_bytes();
        stored.moves();
        let held = join_all([(); 3].map(|()| pool.take(organization(1), KIB))).await;
        let trickling = join_all(held.into_iter().map(trickle));
        let taken = pin!(tokio::time::timeout(
            RECALL_AFTER + Duration::from_secs(2),
            pool.take(organization(2), KIB)
        ));

        let Either::Right((taken, _)) = select(trickling, taken).await else {
            panic!("the parts reached their deadline");
        };

        assert!(taken.is_ok(), "the part waits for the one in storage");
        drop(stored);
    }

    /// A part recalled for one owner stops no recall for another, however long its bytes take
    /// to reach storage.
    #[tokio::test(start_paused = true)]
    async fn a_recalled_part_stops_no_recall_for_another_owner() {
        let pool = BufferPool::new(4 * KIB, KIB);
        let held = join_all([(); 4].map(|()| pool.take(organization(1), KIB))).await;
        let recalled = AtomicUsize::new(0);
        let recalled = &recalled;
        let trickling = join_all(held.iter().map(|part| async move {
            trickle_until_recalled(part).await;
            recalled.fetch_add(1, Ordering::Relaxed);
            // The bytes do not reach storage before the test ends.
            pending::<()>().await;
        }));
        let waiting = join_all([2, 3].map(|n| pool.take(organization(n), KIB)));
        let limit = RECALL_AFTER + Duration::from_secs(2);

        let ended = tokio::time::timeout(limit, join(trickling, waiting)).await;

        assert!(ended.is_err(), "no buffer is free yet");
        assert_eq!(recalled.load(Ordering::Relaxed), 2, "one for each owner");
    }

    /// An owner gets its share, a quarter of the pool, from an owner that holds all of it.
    #[tokio::test(start_paused = true)]
    async fn an_owner_gets_its_share_of_a_pool_that_another_holds() {
        let pool = BufferPool::new(32 * KIB, KIB);
        let first = join_all([(); 32].map(|()| pool.take(organization(1), KIB))).await;
        let got = AtomicUsize::new(0);
        let second = [(); 32].map(|()| async {
            let part = pool.take(organization(2), KIB).await;
            got.fetch_add(1, Ordering::Relaxed);
            trickle(part).await;
        });

        let trickling = join(join_all(first.into_iter().map(trickle)), join_all(second));
        let ended = tokio::time::timeout(Duration::from_mins(4), trickling).await;

        assert!(ended.is_err(), "the parts reached their deadline");
        assert_eq!(got.load(Ordering::Relaxed), 8);
    }

    /// A request that ends while it waits leaves the queue, and one that ends before it sees
    /// its buffer gives the buffer back.
    #[tokio::test]
    async fn a_request_that_ends_early_keeps_nothing_of_the_pool() {
        let pool = BufferPool::new(2 * KIB, KIB);
        let held = pool.take(organization(1), 2 * KIB).await;
        let mut waits = Box::pin(pool.take(organization(2), KIB));
        let mut waits_too = Box::pin(pool.take(organization(3), KIB));
        assert!((&mut waits).now_or_never().is_none());
        assert!((&mut waits_too).now_or_never().is_none());

        drop(waits);
        drop(held);
        drop(waits_too);

        assert!(lock(&pool.state).owners.is_empty());
        let whole = pool.take(organization(1), 2 * KIB).now_or_never();
        assert!(whole.is_some(), "the whole pool is free");
    }

    fn organization(n: u128) -> UploadOwner {
        UploadOwner::Organization(uuid::Uuid::from_u128(n).into())
    }

    /// Holds a part that is never silent, until it must give its buffer back.
    async fn trickle(part: Buffer) {
        trickle_until_recalled(&part).await;
    }

    async fn trickle_until_recalled(part: &Buffer) {
        loop {
            part.got_bytes();
            let more = pin!(tokio::time::sleep(Duration::from_millis(500)));
            let Waited::Arrived(()) = part.wait_for(more).await else {
                return;
            };
        }
    }
}
