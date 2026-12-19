//! Which URL to use next when a file is reachable from several places.
//!
//! Mirrors are not equivalent. One edge holds the whole file and answers in
//! 20 ms; another sits behind a proxy that resets every third connection; a
//! third is only listed on the page and returns 404. A client that assigns
//! segments round-robin and pins them there pays for all three: a segment that
//! lands on the dead mirror retries five times and then fails the download,
//! even though the bytes were available one URL over.
//!
//! This keeps a small amount of state per URL and answers one question: given
//! the URL I was about to use, which one should I actually use?
//!
//! Two rules, both boring on purpose:
//!
//! - A URL that fails is skipped for a while once it has failed twice in a row.
//!   One failure is usually a transient reset; two in a row on the same host is
//!   a pattern, and trying it twenty more times just burns the retry budget.
//! - Nothing else is reordered. Throughput-weighted assignment was considered
//!   and left out: mirror bandwidth is not stable over the length of a
//!   transfer, and a rebalancing pass that measures it costs more segments than
//!   it saves. Failover is the part that turns a dead mirror from a fatal error
//!   into a slightly slower download, and that is the part worth having.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Consecutive failures before a URL is parked.
const FAILURES_BEFORE_PARKING: u32 = 2;

/// How long a parked URL stays out of rotation.
const PARK_DURATION: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
struct MirrorStat {
    failures: u32,
    served: u64,
    parked_until: Option<Instant>,
}

impl Default for MirrorStat {
    fn default() -> Self {
        Self {
            failures: 0,
            served: 0,
            parked_until: None,
        }
    }
}

/// Health of the URLs that can serve one file. Cheap to share across workers:
/// every operation is a short critical section over a vec the length of the
/// mirror list, which is a handful of entries.
#[derive(Debug)]
pub struct MirrorHealth {
    stats: Mutex<Vec<MirrorStat>>,
}

impl MirrorHealth {
    pub fn new(count: usize) -> Self {
        Self {
            stats: Mutex::new(vec![MirrorStat::default(); count.max(1)]),
        }
    }

    pub fn len(&self) -> usize {
        self.stats.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The URL to use, preferring `preferred` when it is healthy.
    ///
    /// Never returns an index outside the list. If every URL is parked the
    /// least-recently-failed one is returned anyway: refusing to download at all
    /// is worse than retrying the only option there is.
    pub fn pick(&self, preferred: usize) -> usize {
        let now = Instant::now();
        let stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        let len = stats.len();
        if len == 1 {
            return 0;
        }
        let start = preferred % len;
        let mut best_parked: Option<(usize, Instant)> = None;
        for step in 0..len {
            let idx = (start + step) % len;
            match stats[idx].parked_until {
                None => return idx,
                Some(until) if until <= now => return idx,
                Some(until) => match best_parked {
                    Some((_, prev)) if prev <= until => {}
                    _ => best_parked = Some((idx, until)),
                },
            }
        }
        best_parked.map(|(idx, _)| idx).unwrap_or(start)
    }

    /// The URL worked. Clears the failure streak so a one-off reset does not
    /// accumulate into a parking.
    /// How many segments each URL actually served, in pool order. Used to ask
    /// which host the bytes really came from, which is not always the URL the
    /// task was created with: a dead primary hands the whole file to a mirror,
    /// and nothing about the bytes says so.
    pub fn served_counts(&self) -> Vec<u64> {
        self.stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|s| s.served)
            .collect()
    }

    pub fn record_success(&self, idx: usize) {
        let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = stats.get_mut(idx) {
            s.failures = 0;
            s.served += 1;
            s.parked_until = None;
        }
    }

    /// The URL failed. Two in a row parks it for a while.
    pub fn record_failure(&self, idx: usize) {
        let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = stats.get_mut(idx) {
            s.failures += 1;
            if s.failures >= FAILURES_BEFORE_PARKING {
                s.parked_until = Some(Instant::now() + PARK_DURATION);
            }
        }
    }

    /// Whether at least one URL is currently usable. Used to decide whether a
    /// failure is worth failing the task over or worth rotating past.
    pub fn has_live_mirror(&self) -> bool {
        let now = Instant::now();
        let stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        stats
            .iter()
            .any(|s| s.parked_until.map(|u| u <= now).unwrap_or(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_which_url_actually_served_the_bytes() {
        let h = MirrorHealth::new(2);
        h.record_failure(0);
        h.record_failure(0);
        for _ in 0..3 {
            h.record_success(1);
        }
        assert_eq!(h.served_counts(), vec![0, 3]);
    }

    #[test]
    fn keeps_the_preferred_url_when_it_is_healthy() {
        let h = MirrorHealth::new(3);
        assert_eq!(h.pick(0), 0);
        assert_eq!(h.pick(2), 2);
    }

    #[test]
    fn a_single_failure_does_not_park_a_url() {
        let h = MirrorHealth::new(2);
        h.record_failure(0);
        assert_eq!(h.pick(0), 0, "one reset is transient");
    }

    #[test]
    fn two_failures_in_a_row_park_a_url() {
        let h = MirrorHealth::new(2);
        h.record_failure(0);
        h.record_failure(0);
        assert_eq!(h.pick(0), 1, "the parked URL is skipped");
    }

    #[test]
    fn a_success_clears_the_streak() {
        let h = MirrorHealth::new(2);
        h.record_failure(0);
        h.record_success(0);
        h.record_failure(0);
        assert_eq!(h.pick(0), 0, "the streak was reset, so this is failure one");
    }

    #[test]
    fn an_unparked_url_comes_back_into_rotation() {
        let h = MirrorHealth::new(2);
        h.record_failure(0);
        h.record_failure(0);
        // Simulate the park expiring without waiting 30 s.
        {
            let mut stats = h.stats.lock().unwrap();
            stats[0].parked_until = Some(Instant::now() - Duration::from_secs(1));
        }
        assert_eq!(h.pick(0), 0);
    }

    #[test]
    fn falls_back_to_a_parked_url_rather_than_refusing_to_download() {
        let h = MirrorHealth::new(2);
        for _ in 0..4 {
            h.record_failure(0);
            h.record_failure(1);
        }
        assert!(!h.has_live_mirror());
        let picked = h.pick(0);
        assert!(picked < 2, "must still return a real index");
    }

    #[test]
    fn a_single_url_is_always_index_zero() {
        let h = MirrorHealth::new(1);
        h.record_failure(0);
        h.record_failure(0);
        assert_eq!(h.pick(0), 0);
    }
}
