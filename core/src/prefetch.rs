//! Background history prefetch queue.
//!
//! A serial, throttled queue of (peer, page) requests for old messages,
//! ported from zapfast's `worker/prefetch.rs`: the queue only decides *when*
//! to ask for a page; the caller performs the fetch and reports the outcome.
//! In-memory per session, nothing persisted.
//!
//! The pacing is deliberately conservative because every request wakes the
//! connection: one background request per `THROTTLE_SECS`, at most
//! `MAX_PAGES_PER_CHAT` pages per chat per session, exponential per-chat
//! backoff on errors, and three strikes pause a chat until `reconnect()`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// Minimum gap between two background history requests (global).
pub const THROTTLE_SECS: u64 = 300;
/// Pages fetched per chat per session before its entries are skipped.
pub const MAX_PAGES_PER_CHAT: u32 = 5;
/// First backoff step on an error; doubles per consecutive failure.
pub const BACKOFF_BASE_SECS: u64 = 30;
/// Backoff ceiling (15 minutes).
pub const BACKOFF_CAP_SECS: u64 = 900;
/// Consecutive failures before a chat pauses until `reconnect()`.
pub const MAX_STRIKES: u32 = 3;

/// One pending background request: the page of `peer` ending right before
/// message `before` (the oldest id the caller already has).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Page {
    pub peer: i64,
    pub before: i32,
}

struct InFlight {
    page: Page,
    /// Set by `promote`: the user just asked for this page, so it no longer
    /// spends the chat's background budget.
    promoted: bool,
}

pub struct PrefetchQueue {
    /// Injectable so tests advance time without sleeping.
    clock: Box<dyn Fn() -> Instant + Send>,
    queue: VecDeque<Page>,
    in_flight: Option<InFlight>,
    last_request: Option<Instant>,
    /// Background pages already fired per chat this session (promotions refund).
    pages: HashMap<i64, u32>,
    /// Consecutive failures per chat; a success resets.
    strikes: HashMap<i64, u32>,
    backoff_until: HashMap<i64, Instant>,
    paused: HashSet<i64>,
    exhausted: HashSet<i64>,
    /// `push`-based session seeding happened; reset by `reconnect`.
    seeded: bool,
}

impl Default for PrefetchQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl PrefetchQueue {
    pub fn new() -> Self {
        Self {
            clock: Box::new(Instant::now),
            queue: VecDeque::new(),
            in_flight: None,
            last_request: None,
            pages: HashMap::new(),
            strikes: HashMap::new(),
            backoff_until: HashMap::new(),
            paused: HashSet::new(),
            exhausted: HashSet::new(),
            seeded: false,
        }
    }

    /// Queue a page request. A request already queued or in flight is not
    /// duplicated.
    /// One-time session seeding: enqueue the first background page of each
    /// chat passed in (UI passes recent dialogs, oldest activity last so the
    /// newest-activity chats drain first). Later calls are no-ops until
    /// `reconnect`.
    pub fn seed(&mut self, peer: i64) {
        if self.seeded {
            return;
        }
        self.seeded = true;
        self.push(peer, 0);
    }

    /// Whether the session's initial seeding has happened.
    pub fn seeded(&self) -> bool {
        self.seeded
    }
    /// Diagnostics for the debug log: (queued, in flight, pages completed
    /// this session, chats currently in backoff after failures).
    pub fn stats(&self) -> (usize, bool, u32, usize) {
        (
            self.queue.len(),
            self.in_flight.is_some(),
            self.pages.values().sum(),
            self.backoff_until.len(),
        )
    }

    pub fn push(&mut self, peer: i64, before: i32) {
        let page = Page { peer, before };
        if self.queue.contains(&page)
            || self.in_flight.as_ref().is_some_and(|f| f.page == page)
        {
            return;
        }
        self.queue.push_back(page);
    }

    /// The user opened `peer` (and needs page `before`, when given): move the
    /// chat's queued entries to the front, requested page first. A matching
    /// request already in flight is promoted instead of duplicated, refunding
    /// the budget it had spent.
    pub fn promote(&mut self, peer: i64, before: Option<i32>) {
        if let Some(in_flight) = &mut self.in_flight
            && in_flight.page.peer == peer
            && before.is_none_or(|b| b == in_flight.page.before)
            && !in_flight.promoted
        {
            in_flight.promoted = true;
            if let Some(count) = self.pages.get_mut(&peer) {
                *count = count.saturating_sub(1);
            }
        }
        let (mut chat_entries, rest): (VecDeque<_>, VecDeque<_>) = self
            .queue
            .drain(..)
            .partition(|page| page.peer == peer);
        if let Some(b) = before
            && let Some(index) = chat_entries
                .iter()
                .position(|page| page.peer == peer && page.before == b)
        {
            let page = chat_entries.remove(index).expect("index from position");
            chat_entries.push_front(page);
        }
        chat_entries.extend(rest);
        self.queue = chat_entries;
    }

    /// Fire the next eligible request, honoring the global throttle, the
    /// serial in-flight slot, per-chat caps, backoff and pause/exhausted
    /// states. Ineligible entries stay queued for later.
    pub fn next(&mut self) -> Option<Page> {
        if self.in_flight.is_some() {
            return None;
        }
        let now = (self.clock)();
        if self
            .last_request
            .is_some_and(|last| last + Duration::from_secs(THROTTLE_SECS) > now)
        {
            return None;
        }
        let index = self
            .queue
            .iter()
            .position(|page| self.eligible(page, now))?;
        let page = self.queue.remove(index).expect("index from position");
        self.last_request = Some(now);
        *self.pages.entry(page.peer).or_default() += 1;
        self.in_flight = Some(InFlight {
            page,
            promoted: false,
        });
        Some(page)
    }

    /// A fired request succeeded. `has_more == false` marks the chat
    /// exhausted for the session; its queued entries are skipped until
    /// `reconnect()`.
    pub fn complete(&mut self, page: Page, has_more: bool) {
        if self.in_flight.as_ref().is_some_and(|f| f.page == page) {
            self.in_flight = None;
        }
        self.strikes.remove(&page.peer);
        self.backoff_until.remove(&page.peer);
        if !has_more {
            self.exhausted.insert(page.peer);
        }
    }

    /// A fired request failed: the page goes back into the queue for a retry
    /// behind everything else, the chat backs off exponentially, and after
    /// `MAX_STRIKES` consecutive failures it pauses until `reconnect()`.
    pub fn fail(&mut self, page: Page) {
        if self.in_flight.as_ref().is_some_and(|f| f.page == page) {
            self.in_flight = None;
        }
        self.queue.push_back(page);
        let strikes = self.strikes.entry(page.peer).or_default();
        *strikes += 1;
        if *strikes >= MAX_STRIKES {
            self.paused.insert(page.peer);
            return;
        }
        let delay = (BACKOFF_BASE_SECS << (*strikes - 1)).min(BACKOFF_CAP_SECS);
        self.backoff_until
            .insert(page.peer, (self.clock)() + Duration::from_secs(delay));
    }

    /// The connection came back: paused and exhausted states, backoffs and
    /// the lost in-flight request are cleared. Queued entries survive.
    pub fn reconnect(&mut self) {
        self.paused.clear();
        self.exhausted.clear();
        self.strikes.clear();
        self.backoff_until.clear();
        self.in_flight = None;
        self.seeded = false;
    }

    fn eligible(&self, page: &Page, now: Instant) -> bool {
        !self.paused.contains(&page.peer)
            && !self.exhausted.contains(&page.peer)
            && self.pages.get(&page.peer).copied().unwrap_or_default() < MAX_PAGES_PER_CHAT
            && !self
                .backoff_until
                .get(&page.peer)
                .is_some_and(|&until| now < until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Fixture {
        queue: PrefetchQueue,
        /// Milliseconds since the fixture's epoch; the queue's clock reads it.
        offset_ms: Arc<AtomicU64>,
    }

    impl Fixture {
        fn new() -> Self {
            let base = Instant::now();
            let offset_ms = Arc::new(AtomicU64::new(0));
            let queue = PrefetchQueue {
                clock: {
                    let offset_ms = Arc::clone(&offset_ms);
                    Box::new(move || {
                        base + Duration::from_millis(offset_ms.load(Ordering::Relaxed))
                    })
                },
                ..PrefetchQueue::new()
            };
            Self { queue, offset_ms }
        }

        fn advance(&self, secs: u64) {
            self.offset_ms.fetch_add(secs * 1000, Ordering::Relaxed);
        }

        /// Fire the head of the queue (throttle already elapsed) and report
        /// success.
        fn serve(&mut self, has_more: bool) -> Option<Page> {
            let page = self.queue.next();
            self.advance(THROTTLE_SECS);
            if let Some(page) = page {
                self.queue.complete(page, has_more);
            }
            page
        }
    }

    #[test]
    fn throttle_blocks_requests_inside_the_window() {
        let mut f = Fixture::new();
        f.queue.push(1, 100);
        f.queue.push(2, 100);
        let first = f.queue.next().expect("first request fires immediately");
        assert_eq!(first.peer, 1);
        // Serial: nothing fires while a request is in flight.
        assert!(f.queue.next().is_none());
        f.queue.complete(first, true);
        // 299s into the throttle window: still blocked.
        f.advance(THROTTLE_SECS - 1);
        assert!(f.queue.next().is_none());
        f.advance(1);
        assert_eq!(f.queue.next().map(|p| p.peer), Some(2));
    }

    #[test]
    fn five_page_cap_per_chat_per_session() {
        let mut f = Fixture::new();
        for before in 0..6 {
            f.queue.push(1, before);
        }
        for _ in 0..MAX_PAGES_PER_CHAT {
            assert!(f.serve(true).is_some(), "page within budget fires");
        }
        assert_eq!(f.queue.pages[&1], MAX_PAGES_PER_CHAT);
        // The 6th entry never fires; another chat still does.
        assert!(f.queue.next().is_none());
        f.queue.push(2, 0);
        assert_eq!(f.queue.next().map(|p| p.peer), Some(2));
    }

    #[test]
    fn backoff_doubles_then_pauses_until_reconnect() {
        let mut f = Fixture::new();
        f.queue.push(1, 1);
        f.queue.push(2, 1);
        let page = f.queue.next().expect("fire");
        f.queue.fail(page);
        assert_eq!(
            f.queue.backoff_until[&1] - fixture_now(&f),
            Duration::from_secs(BACKOFF_BASE_SECS),
            "first failure backs off 30s"
        );
        // The throttle gap dwarfs the 30s backoff, so the other chat fires next.
        f.advance(THROTTLE_SECS);
        let page = f.queue.next().expect("other chat unaffected by peer 1's backoff");
        f.queue.complete(page, true);
        f.advance(THROTTLE_SECS);
        let page = f.queue.next().expect("peer 1 backoff (30s) long elapsed");
        assert_eq!(page.peer, 1);
        let fired_at = fixture_now(&f);
        f.queue.fail(page);
        assert_eq!(
            f.queue.backoff_until[&1] - fired_at,
            Duration::from_secs(BACKOFF_BASE_SECS * 2),
            "second consecutive failure doubles the backoff"
        );
        f.advance(THROTTLE_SECS);
        let page = f.queue.next().expect("60s backoff elapsed under the 300s throttle");
        f.queue.fail(page);
        // Third strike: paused, no backoff elapses.
        f.advance(BACKOFF_CAP_SECS);
        assert!(f.queue.next().is_none(), "paused chat never fires");
        f.queue.reconnect();
        assert_eq!(f.queue.next().map(|p| p.peer), Some(1), "reconnect resumes");
    }

    #[test]
    fn success_resets_strikes() {
        let mut f = Fixture::new();
        f.queue.push(1, 1);
        f.queue.push(1, 2);
        let page = f.queue.next().expect("fire");
        f.queue.fail(page);
        f.advance(THROTTLE_SECS);
        let page = f.queue.next().expect("30s backoff elapsed");
        f.queue.complete(page, true);
        f.advance(THROTTLE_SECS);
        let page = f.queue.next().expect("failed page was re-queued and fires again");
        assert_eq!(page.before, 1, "the failed page is retried last");
        let fired_at = fixture_now(&f);
        f.queue.fail(page);
        assert_eq!(
            f.queue.backoff_until[&1] - fired_at,
            Duration::from_secs(BACKOFF_BASE_SECS),
            "strike counter was reset: backoff is 30s again, not 60s"
        );
    }

    /// Fixture time as an `Instant`, for asserting backoff lengths.
    fn fixture_now(f: &Fixture) -> Instant {
        (f.queue.clock)()
    }

    #[test]
    fn promotion_moves_the_chat_to_the_front() {
        let mut f = Fixture::new();
        f.queue.push(1, 1);
        f.queue.push(1, 2);
        f.queue.push(2, 1);
        f.queue.promote(2, None);
        assert_eq!(f.queue.next().map(|p| p.peer), Some(2));
    }

    #[test]
    fn promotion_puts_the_requested_page_first() {
        let mut f = Fixture::new();
        f.queue.push(1, 1);
        f.queue.push(1, 2);
        f.queue.promote(1, Some(2));
        assert_eq!(f.queue.next(), Some(Page { peer: 1, before: 2 }));
    }

    #[test]
    fn in_flight_promotion_refunds_the_budget() {
        let mut f = Fixture::new();
        for before in 0..6 {
            f.queue.push(1, before);
        }
        let page = f.queue.next().expect("fire");
        f.queue.promote(page.peer, Some(page.before));
        f.queue.complete(page, true);
        f.advance(THROTTLE_SECS);
        assert_eq!(f.queue.pages[&1], 0, "promoted page spent no budget");
        // All five remaining pages still fit the per-chat cap.
        for _ in 0..MAX_PAGES_PER_CHAT {
            assert!(f.serve(true).is_some());
        }
    }

    #[test]
    fn in_flight_promotion_does_not_duplicate_the_request() {
        let mut f = Fixture::new();
        f.queue.push(1, 1);
        let page = f.queue.next().expect("fire");
        f.queue.push(page.peer, page.before);
        assert_eq!(f.queue.queue.len(), 0, "push of an in-flight page is a no-op");
        f.queue.promote(page.peer, Some(page.before));
        assert_eq!(f.queue.queue.len(), 0);
        assert!(f.queue.in_flight.as_ref().is_some_and(|f| f.promoted));
    }

    #[test]
    fn exhaustion_blocks_until_reconnect() {
        let mut f = Fixture::new();
        f.queue.push(1, 1);
        f.queue.push(1, 2);
        let page = f.queue.next().expect("fire");
        f.queue.complete(page, false);
        f.advance(THROTTLE_SECS);
        assert!(f.queue.next().is_none(), "exhausted chat is skipped");
        f.queue.reconnect();
        assert!(f.queue.next().is_some(), "reconnect clears exhaustion");
    }

    #[test]
    fn push_deduplicates_queue_and_in_flight() {
        let mut f = Fixture::new();
        f.queue.push(1, 1);
        f.queue.push(1, 1);
        assert_eq!(f.queue.queue.len(), 1);
        let page = f.queue.next().expect("fire");
        f.queue.push(1, 1);
        assert_eq!(f.queue.queue.len(), 0);
        f.queue.complete(page, true);
    }

    #[test]
    fn reconnect_clears_the_lost_in_flight_request() {
        let mut f = Fixture::new();
        f.queue.push(1, 1);
        f.queue.push(2, 1);
        assert!(f.queue.next().is_some());
        f.queue.reconnect();
        f.advance(THROTTLE_SECS);
        assert!(f.queue.next().is_some(), "reconnect frees the serial slot");
    }
}
