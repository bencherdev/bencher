use std::{
    collections::{HashMap, VecDeque},
    hash::Hash,
    time::{Duration, SystemTime},
};

use dashmap::{DashMap, mapref::one::RefMut};

use crate::Buckets;
use crate::snapshot::{EpochBucket, RateLimiterSnapshot, WindowSnapshot};

pub const MINUTE: Duration = Duration::from_mins(1);
pub const HOUR: Duration = Duration::from_hours(1);
pub const DAY: Duration = Duration::from_hours(24);

const DEFAULT_CAPACITY: usize = 1;

pub struct RateLimiter<K> {
    minute: Window<K>,
    hour: Window<K>,
    day: Window<K>,
}

#[derive(Debug, Clone, Copy)]
pub struct RateLimits {
    pub minute: usize,
    pub hour: usize,
    pub day: usize,
}

/// An event [`RateLimiter::reserve`] counted, by when, to give back with [`RateLimiter::release`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reservation(SystemTime);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interval {
    Minute,
    Hour,
    Day,
}

impl std::fmt::Display for Interval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Minute => write!(f, "minute"),
            Self::Hour => write!(f, "hour"),
            Self::Day => write!(f, "day"),
        }
    }
}

impl<K> RateLimiter<K>
where
    K: PartialEq + Eq + Hash + Clone + Copy,
{
    pub fn new(limits: RateLimits) -> Self {
        let RateLimits { minute, hour, day } = limits;
        Self {
            minute: Window::new(MINUTE, minute),
            hour: Window::new(HOUR, hour),
            day: Window::new(DAY, day),
        }
    }

    pub fn check(&self, key: K) -> Option<Interval> {
        let minute = self.minute.check(key);
        let hour = self.hour.check(key);
        let day = self.day.check(key);
        if !minute {
            Some(Interval::Minute)
        } else if !hour {
            Some(Interval::Hour)
        } else if !day {
            Some(Interval::Day)
        } else {
            None
        }
    }

    /// Count an event for `key` only if every window has room for it, and return the reservation
    /// that gives it back. Otherwise count nothing, and return how long until every window has
    /// room.
    pub fn reserve(&self, key: K) -> Result<Reservation, Duration> {
        let now = SystemTime::now();
        self.acquire_at(key, now).map(|()| Reservation(now))
    }

    /// Give back an event [`Self::reserve`] counted for `key`, from the buckets it was counted in.
    /// A window it has aged out of has nothing to give back.
    pub fn release(&self, key: K, reservation: Reservation) {
        self.release_at(key, reservation, SystemTime::now());
    }

    fn release_at(&self, key: K, Reservation(counted): Reservation, now: SystemTime) {
        // In the order every acquire locks the windows.
        let mut minute = self.minute.events(key, now);
        let mut hour = self.hour.events(key, now);
        let mut day = self.day.events(key, now);
        minute.release(self.minute.buckets.now_bucket(counted));
        hour.release(self.hour.buckets.now_bucket(counted));
        day.release(self.day.buckets.now_bucket(counted));
    }

    fn acquire_at(&self, key: K, now: SystemTime) -> Result<(), Duration> {
        // Every acquire and every wait locks the windows in this order and no other caller holds
        // two at once, so the three locks never deadlock.
        let mut minute = self.minute.events(key, now);
        let mut hour = self.hour.events(key, now);
        let mut day = self.day.events(key, now);
        if let Some(wait) = self.longest_wait(&minute, &hour, &day, now) {
            return Err(wait);
        }
        minute.record(self.minute.buckets.now_bucket(now));
        hour.record(self.hour.buckets.now_bucket(now));
        day.record(self.day.buckets.now_bucket(now));
        Ok(())
    }

    /// How long until every window has room for another event for `key`, if one is full.
    /// Counts nothing.
    pub fn wait(&self, key: K) -> Option<Duration> {
        self.wait_at(key, SystemTime::now())
    }

    fn wait_at(&self, key: K, now: SystemTime) -> Option<Duration> {
        let minute = self.minute.events(key, now);
        let hour = self.hour.events(key, now);
        let day = self.day.events(key, now);
        self.longest_wait(&minute, &hour, &day, now)
    }

    /// The longest wait of the windows the key's events fill, if they fill any.
    fn longest_wait(
        &self,
        minute: &BucketedEvents,
        hour: &BucketedEvents,
        day: &BucketedEvents,
        now: SystemTime,
    ) -> Option<Duration> {
        [
            self.minute.wait(minute, now),
            self.hour.wait(hour, now),
            self.day.wait(day, now),
        ]
        .into_iter()
        .flatten()
        .max()
    }

    /// Compact all 3 windows, dropping every key whose events have all aged out.
    ///
    /// Returns the total number of evicted keys.
    pub fn prune(&self) -> usize {
        self.minute.prune() + self.hour.prune() + self.day.prune()
    }

    pub fn snapshot(&self) -> RateLimiterSnapshot<K> {
        RateLimiterSnapshot {
            minute: self.minute.snapshot(),
            hour: self.hour.snapshot(),
            day: self.day.snapshot(),
        }
    }

    pub fn restore(&self, snapshot: RateLimiterSnapshot<K>) {
        let RateLimiterSnapshot { minute, hour, day } = snapshot;
        self.minute.restore(minute);
        self.hour.restore(hour);
        self.day.restore(day);
    }
}

struct Window<K> {
    buckets: Buckets,
    limit: usize,
    event_map: DashMap<K, BucketedEvents>,
}

impl<K> Window<K>
where
    K: PartialEq + Eq + Hash,
{
    fn new(duration: Duration, limit: usize) -> Self {
        Self {
            buckets: Buckets::new(duration),
            limit,
            event_map: DashMap::new(),
        }
    }

    fn snapshot(&self) -> WindowSnapshot<K>
    where
        K: Clone,
    {
        self.snapshot_at(SystemTime::now())
    }

    fn snapshot_at(&self, now: SystemTime) -> WindowSnapshot<K>
    where
        K: Clone,
    {
        let cutoff = self.buckets.cutoff_bucket(now);
        let mut events = HashMap::new();
        for entry in &self.event_map {
            let buckets: Vec<(EpochBucket, u32)> = entry
                .value()
                .buckets
                .iter()
                .filter(|(bucket, _)| *bucket >= cutoff)
                .copied()
                .collect();
            if !buckets.is_empty() {
                events.insert(entry.key().clone(), buckets);
            }
        }
        WindowSnapshot { events }
    }

    fn restore(&self, snapshot: WindowSnapshot<K>) {
        self.restore_at(snapshot, SystemTime::now());
    }

    fn restore_at(&self, snapshot: WindowSnapshot<K>, now: SystemTime) {
        let cutoff = self.buckets.cutoff_bucket(now);
        for (key, buckets) in snapshot.events {
            let filtered: VecDeque<(u64, u32)> = buckets
                .into_iter()
                .filter(|(bucket, _)| *bucket >= cutoff)
                .collect();
            let total: usize = filtered.iter().map(|(_, c)| *c as usize).sum();
            if total > 0 {
                self.event_map.insert(
                    key,
                    BucketedEvents {
                        buckets: filtered,
                        total,
                    },
                );
            }
        }
    }

    /// Drop every key whose events have all aged out of the window.
    ///
    /// Returns the number of evicted keys. The count is advisory: concurrent traffic can add or
    /// remove keys while the pass runs, so it is only ever used for reporting.
    fn prune(&self) -> usize {
        let cutoff = self.buckets.cutoff_bucket(SystemTime::now());
        let before = self.event_map.len();
        self.event_map.retain(|_, events| {
            events.prune(cutoff);
            events.total > 0
        });
        before.saturating_sub(self.event_map.len())
    }

    fn check(&self, key: K) -> bool {
        self.check_at(key, SystemTime::now())
    }

    /// The key's events still in the window ending at `now`, locked until the guard drops.
    fn events(&self, key: K, now: SystemTime) -> RefMut<'_, K, BucketedEvents> {
        let mut events = self
            .event_map
            .entry(key)
            .or_insert_with(|| BucketedEvents::with_capacity(DEFAULT_CAPACITY));
        events.prune(self.buckets.cutoff_bucket(now));
        events
    }

    /// How long until `events` leave room for one more, if they fill the window.
    fn wait(&self, events: &BucketedEvents, now: SystemTime) -> Option<Duration> {
        if events.total < self.limit {
            return None;
        }
        let excess = events.total.saturating_sub(self.limit).saturating_add(1);
        let mut released = 0;
        let bucket = events.buckets.iter().find_map(|&(bucket, count)| {
            released += count as usize;
            (released >= excess).then_some(bucket)
        });
        // A limit of zero never has room.
        Some(bucket.map_or(self.buckets.window(), |bucket| {
            self.buckets.until_released(bucket, now)
        }))
    }

    fn check_at(&self, key: K, now: SystemTime) -> bool {
        let now_bucket = self.buckets.now_bucket(now);
        let cutoff = self.buckets.cutoff_bucket(now);

        let mut entry = self
            .event_map
            .entry(key)
            .or_insert_with(|| BucketedEvents::with_capacity(DEFAULT_CAPACITY));
        entry.prune(cutoff);

        if entry.total < self.limit {
            entry.record(now_bucket);
            true
        } else {
            entry.evict_oldest();
            entry.record(now_bucket);
            false
        }
    }
}

struct BucketedEvents {
    buckets: VecDeque<(u64, u32)>,
    total: usize,
}

impl BucketedEvents {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            buckets: VecDeque::with_capacity(capacity),
            total: 0,
        }
    }

    fn prune(&mut self, cutoff: u64) {
        while self
            .buckets
            .front()
            .is_some_and(|(bucket, _)| *bucket < cutoff)
        {
            if let Some((_, count)) = self.buckets.pop_front() {
                self.total = self.total.saturating_sub(count as usize);
            }
        }
    }

    fn record(&mut self, now_bucket: u64) {
        if let Some((bucket, count)) = self.buckets.back_mut()
            && *bucket == now_bucket
        {
            *count = count.saturating_add(1);
            self.total = self.total.saturating_add(1);
            return;
        }
        self.buckets.push_back((now_bucket, 1));
        self.total = self.total.saturating_add(1);
    }

    /// Take one event out of `bucket`, if it still holds one.
    fn release(&mut self, bucket: u64) {
        let Some(index) = self.buckets.iter().position(|(held, _)| *held == bucket) else {
            return;
        };
        if let Some((_, count)) = self.buckets.get_mut(index) {
            if *count > 1 {
                *count -= 1;
            } else {
                self.buckets.remove(index);
            }
            self.total = self.total.saturating_sub(1);
        }
    }

    fn evict_oldest(&mut self) {
        if let Some((_, count)) = self.buckets.front_mut() {
            if *count > 1 {
                *count -= 1;
            } else {
                self.buckets.pop_front();
            }
            self.total = self.total.saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use hegel::{PrintableGenerator, TestCase, generators as gs};

    use super::*;

    fn test_now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_hours(240)
    }

    // Every window limits on its own, and the shortest full one is named.
    #[test]
    fn check_names_the_shortest_full_window() {
        for (minute, hour, day, interval) in [
            (1, 9, 9, Interval::Minute),
            (9, 1, 9, Interval::Hour),
            (9, 9, 1, Interval::Day),
            (9, 1, 1, Interval::Hour),
            (1, 1, 1, Interval::Minute),
        ] {
            let limits = RateLimits { minute, hour, day };
            let limiter = RateLimiter::new(limits);
            assert_eq!(limiter.check(1u32), None, "{limits:?}");
            assert_eq!(limiter.check(1u32), Some(interval), "{limits:?}");
        }
    }

    #[test]
    fn multiple_keys_independent() {
        let limiter = RateLimiter::new(RateLimits {
            minute: 1,
            hour: 100,
            day: 1000,
        });
        assert!(limiter.check(1u32).is_none());
        assert!(limiter.check(2u32).is_none());
        assert!(limiter.check(1u32).is_some());
        assert!(limiter.check(2u32).is_some());
    }

    #[test]
    fn all_windows_record_even_when_limited() {
        let limiter = RateLimiter::new(RateLimits {
            minute: 1,
            hour: 1000,
            day: 10000,
        });
        assert!(limiter.check(1u32).is_none());
        assert_eq!(limiter.check(1u32), Some(Interval::Minute));

        let snapshot = limiter.snapshot();
        assert!(snapshot.hour.events.contains_key(&1u32));
        assert!(snapshot.day.events.contains_key(&1u32));
    }

    #[test]
    fn snapshot_round_trip() {
        let limiter = RateLimiter::new(RateLimits {
            minute: 100,
            hour: 1000,
            day: 10000,
        });
        limiter.check(1u32);
        limiter.check(2u32);

        let snapshot = limiter.snapshot();

        let limiter2 = RateLimiter::new(RateLimits {
            minute: 100,
            hour: 1000,
            day: 10000,
        });
        limiter2.restore(snapshot);

        let snapshot2 = limiter2.snapshot();
        assert!(snapshot2.minute.events.contains_key(&1u32));
        assert!(snapshot2.minute.events.contains_key(&2u32));
    }

    /// Whether an event recorded at `event` still counts against a limit of one at `probe`.
    fn counted_at(window: Duration, event: SystemTime, probe: SystemTime) -> bool {
        let window = Window::new(window, 1);
        assert!(window.check_at(1u32, event));
        !window.check_at(1, probe)
    }

    // `test_now()` is a multiple of every bucket size used, so `event - offset` starts a bucket.
    #[test]
    fn event_counts_for_the_window_and_at_most_one_bucket_more() {
        for (window, bucket) in [
            (MINUTE, Duration::from_secs(5)),
            (HOUR, Duration::from_mins(5)),
            (DAY, Duration::from_hours(2)),
        ] {
            for offset in [
                Duration::ZERO,
                Duration::from_secs(1),
                bucket.saturating_sub(Duration::from_secs(1)),
            ] {
                let event = test_now() + offset;
                assert!(counted_at(
                    window,
                    event,
                    event + window - Duration::from_secs(1)
                ));
                assert!(counted_at(
                    window,
                    event,
                    event + window + bucket - Duration::from_secs(1) - offset
                ));
                assert!(!counted_at(window, event, event + window + bucket));
            }
        }
    }

    const SECOND: Duration = Duration::from_secs(1);

    /// What is reserved for each key, to hold the limiter to its promise: a reservation counts in a
    /// window for the window's length, and for at most a twelfth of it more.
    struct Model {
        limiter: RateLimiter<usize>,
        windows: [(Duration, usize); 3],
        now: SystemTime,
        held: [Vec<SystemTime>; 2],
    }

    #[hegel::state_machine]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "a rule takes its test case by value"
    )]
    impl Model {
        fn new(limits: RateLimits, now: SystemTime) -> Self {
            let RateLimits { minute, hour, day } = limits;
            Self {
                limiter: RateLimiter::new(limits),
                windows: [(MINUTE, minute), (HOUR, hour), (DAY, day)],
                now,
                held: [Vec::new(), Vec::new()],
            }
        }

        /// Whether some window is full at `now` when each reservation counts for `counts(window)`.
        fn is_full(&self, key: usize, now: SystemTime, counts: fn(Duration) -> Duration) -> bool {
            self.windows.iter().any(|&(window, limit)| {
                let counted = self.held[key]
                    .iter()
                    .filter(|&&reserved| now.duration_since(reserved).unwrap() < counts(window));
                counted.count() >= limit
            })
        }

        /// Reserve if every window has room, and otherwise return how long until it does.
        fn try_reserve(&mut self, key: usize) -> Option<Duration> {
            let at_least = |window| window;
            let at_most = |window| window + window / 12;
            let wait = self.limiter.wait_at(key, self.now);
            assert_eq!(self.limiter.acquire_at(key, self.now).err(), wait);
            let room = self.now + wait.unwrap_or_default();
            assert!(!self.is_full(key, room, at_least), "room too early");
            if wait.is_some() {
                assert!(self.is_full(key, room - SECOND, at_most), "room too late");
            } else {
                self.held[key].push(self.now);
            }
            wait
        }

        #[rule]
        fn pass_time(&mut self, tc: TestCase) {
            self.now += tc.draw(gs::sampled_from(vec![
                SECOND,
                Duration::from_secs(5),
                MINUTE,
                Duration::from_mins(5),
                HOUR,
                Duration::from_hours(2),
                DAY,
            ]));
        }

        #[rule]
        fn reserve(&mut self, tc: TestCase) {
            let key = tc.draw(keys());
            for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(6)) {
                self.try_reserve(key);
            }
        }

        #[rule]
        fn release(&mut self, tc: TestCase) {
            let key = tc.draw(keys());
            tc.assume(!self.held[key].is_empty());
            let index = tc.draw(gs::integers::<usize>().max_value(self.held[key].len() - 1));
            let counted = self.held[key].remove(index);
            self.limiter.release_at(key, Reservation(counted), self.now);
        }

        #[rule]
        fn wait_until_there_is_room(&mut self, tc: TestCase) {
            let key = tc.draw(keys());
            let wait = self.limiter.wait_at(key, self.now);
            tc.assume(wait.is_some());
            self.now += wait.unwrap().saturating_sub(SECOND);
            assert_eq!(self.try_reserve(key), Some(SECOND));
            self.now += SECOND;
            assert_eq!(self.try_reserve(key), None);
        }
    }

    fn keys() -> impl PrintableGenerator<usize> {
        gs::integers().max_value(1)
    }

    #[hegel::test]
    fn property_reservations_fill_each_window_to_its_limit_and_no_further(tc: TestCase) {
        let limit = || gs::integers::<usize>().min_value(1).max_value(6);
        let limits = RateLimits {
            minute: tc.draw(limit()),
            hour: tc.draw(limit()),
            day: tc.draw(limit()),
        };
        let since = tc.draw(gs::integers::<u64>().max_value(24 * 60 * 60 * 1000));
        let start = test_now() + Duration::from_millis(since);
        hegel::stateful::machine(Model::new(limits, start)).run(tc);
    }

    // A key over a limit the configuration lowered waits out its whole excess, oldest first.
    #[test]
    fn acquire_waits_out_every_event_over_the_limit() {
        let limiter = RateLimiter::new(RateLimits {
            minute: 1,
            hour: 100,
            day: 1000,
        });
        let start = test_now();
        limiter.minute.restore_at(
            WindowSnapshot {
                events: HashMap::from([(
                    1u32,
                    vec![
                        (Buckets::new(MINUTE).now_bucket(start), 2),
                        (
                            Buckets::new(MINUTE).now_bucket(start + Duration::from_secs(10)),
                            1,
                        ),
                    ],
                )]),
            },
            start,
        );
        let probe = start + Duration::from_secs(20);
        let released = start + Duration::from_secs(10) + MINUTE + Duration::from_secs(5);
        assert_eq!(
            limiter.acquire_at(1, probe),
            Err(released.duration_since(probe).unwrap())
        );
    }

    #[test]
    fn rejected_check_evicts_the_oldest_and_records() {
        let window = Window::new(MINUTE, 2);
        let start = test_now();
        assert!(window.check_at(1u32, start));
        assert!(window.check_at(1, start));
        let rejected = start + Duration::from_secs(30);
        for _ in 0..3 {
            assert!(!window.check_at(1, rejected));
        }
        // No check result can observe the eviction: it only keeps the total at the limit.
        assert_eq!(window.event_map.get(&1).unwrap().total, 2);

        assert!(!window.check_at(1, start + MINUTE + Duration::from_secs(5)));
    }

    #[test]
    fn snapshot_round_trip_keeps_the_limit() {
        let now = test_now();
        let window = Window::new(MINUTE, 2);
        assert!(window.check_at(1u32, now - Duration::from_secs(50)));
        assert!(window.check_at(1, now));

        let restored = Window::new(MINUTE, 2);
        restored.restore_at(window.snapshot_at(now), now);
        assert!(!restored.check_at(1, now));
    }

    #[test]
    fn restore_after_time_advances_drops_expired_buckets() {
        let now = test_now();
        let window = Window::new(MINUTE, 2);
        assert!(window.check_at(1u32, now - Duration::from_secs(50)));
        assert!(window.check_at(1, now));
        let snapshot = window.snapshot_at(now);

        let later = now + Duration::from_secs(15);
        let restored = Window::new(MINUTE, 2);
        restored.restore_at(snapshot, later);
        assert!(restored.check_at(1, later));
        assert!(!restored.check_at(1, later));
    }

    fn stale_bucket(window: Duration) -> EpochBucket {
        Buckets::new(window).now_bucket(test_now() - Duration::from_mins(2))
    }

    fn stale_events(window: Duration) -> BucketedEvents {
        BucketedEvents {
            buckets: VecDeque::from([(stale_bucket(window), 3)]),
            total: 3,
        }
    }

    #[test]
    fn prune_returns_evicted_count() {
        let window: Window<u32> = Window::new(Duration::from_mins(1), 100);
        window.event_map.insert(1, stale_events(MINUTE));
        window.event_map.insert(2, stale_events(MINUTE));

        assert_eq!(window.prune(), 2);
        assert!(window.event_map.is_empty());
    }

    #[test]
    fn prune_does_not_count_live_keys() {
        let window: Window<u32> = Window::new(Duration::from_mins(1), 100);
        window.event_map.insert(1, stale_events(MINUTE));
        assert!(window.check(2));

        assert_eq!(window.prune(), 1);
        assert!(!window.event_map.contains_key(&1));
        assert!(window.event_map.contains_key(&2));
    }

    #[test]
    fn rate_limiter_prune_sums_windows() {
        let limiter: RateLimiter<u32> = RateLimiter::new(RateLimits {
            minute: 100,
            hour: 1000,
            day: 10000,
        });
        limiter.minute.event_map.insert(1, stale_events(MINUTE));
        limiter.hour.event_map.insert(1, stale_events(HOUR));
        limiter.hour.event_map.insert(2, stale_events(HOUR));
        limiter.day.event_map.insert(1, stale_events(DAY));

        assert_eq!(limiter.prune(), 4);
    }

    #[test]
    fn evict_decrements_count() {
        let mut events = BucketedEvents::with_capacity(1);
        events.record(100);
        events.record(100);
        events.record(100);
        assert_eq!(events.total, 3);

        events.evict_oldest();
        assert_eq!(events.total, 2);
        assert_eq!(events.buckets[0], (100, 2));

        events.evict_oldest();
        assert_eq!(events.total, 1);
        assert_eq!(events.buckets[0], (100, 1));

        events.evict_oldest();
        assert_eq!(events.total, 0);
        assert!(events.buckets.is_empty());
    }
}
