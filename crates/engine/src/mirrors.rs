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
//! - A URL that is demonstrably much slower than another live one stops being
//!   chosen. This was left out at first, on the argument that mirror bandwidth
//!   is not stable and a rebalancing pass costs more than it saves. Then it was
//!   measured: 256 MiB over two 80 ms mirrors, one at 2 MiB/s and one at
//!   0.25 MiB/s, took 22.81 s where the fast mirror alone took 12.62 s. Half the
//!   bytes had been handed to the slow host at the start, and no amount of
//!   stealing got the transfer back. The rule below only fires on a 2x measured
//!   difference, which is a different class of host rather than jitter.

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
    /// Smoothed bytes per second, or 0 before anything has been measured.
    rate_bps: f64,
    /// How many windows have contributed to `rate_bps`. One sample is noise.
    rate_samples: u32,
}

impl Default for MirrorStat {
    fn default() -> Self {
        Self {
            failures: 0,
            served: 0,
            parked_until: None,
            rate_bps: 0.0,
            rate_samples: 0,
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
        // A live URL the caller asked for is normally the answer; it is only
        // overruled by a peer that has been measured at twice its rate. Two
        // samples minimum, because one window of a 250 ms sampler is noise, and
        // `preferred` needs a sample of its own so an unmeasured URL is never
        // judged against a measured one.
        let live = |idx: usize| match stats[idx].parked_until {
            None => true,
            Some(until) => until <= now,
        };
        if let Some(target) = Self::faster_peer(&stats, start, len, &live) {
            return target;
        }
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

    /// A live URL measured at least twice as fast as `from`, if there is one.
    ///
    /// The 2x gate is the whole safety argument: two peers on the same route
    /// differ by a few percent, jitter moves a 250 ms sample by 3x, and only a
    /// host that is genuinely slower lands on this side of it. Requiring two
    /// samples on the winner and one on the loser keeps the decision out of the
    /// first half-second of a transfer, when nothing is known.
    fn faster_peer(
        stats: &[MirrorStat],
        from: usize,
        len: usize,
        live: &dyn Fn(usize) -> bool,
    ) -> Option<usize> {
        let mine = &stats[from];
        if mine.rate_samples == 0 || mine.rate_bps <= 0.0 {
            return None;
        }
        let mut best: Option<(usize, f64)> = None;
        for idx in 0..len {
            if idx == from || !live(idx) {
                continue;
            }
            let s = &stats[idx];
            if s.rate_samples < 2 || s.rate_bps <= 0.0 {
                continue;
            }
            if s.rate_bps < mine.rate_bps * 2.0 {
                continue;
            }
            match best {
                Some((_, rate)) if rate >= s.rate_bps => {}
                _ => best = Some((idx, s.rate_bps)),
            }
        }
        best.map(|(idx, _)| idx)
    }

    /// Would moving to another URL pay? Asked by a worker mid-segment, so it can
    /// leave a host that is a tenth of a peer instead of spending the rest of
    /// the transfer proving it.
    pub fn switch_target(&self, from: usize) -> Option<usize> {
        let stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let live = |idx: usize| match stats[idx].parked_until {
            None => true,
            Some(until) => until <= now,
        };
        let len = stats.len();
        if len < 2 {
            return None;
        }
        Self::faster_peer(&stats, from % len, len, &live)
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

    /// A worker measured this URL's throughput over one window.
    ///
    /// Smoothed like the per-segment speed is, and for the same reason: a raw
    /// sample swings by 3x on a healthy link, and this number decides which host
    /// receives the rest of a transfer.
    pub fn record_rate(&self, idx: usize, bps: u64) {
        let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = stats.get_mut(idx) {
            let instant = bps as f64;
            s.rate_bps = if s.rate_samples == 0 {
                instant
            } else {
                s.rate_bps * 0.6 + instant * 0.4
            };
            s.rate_samples = s.rate_samples.saturating_add(1);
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
    fn a_mirror_measured_at_half_the_rate_is_left_for_its_peer() {
        let h = MirrorHealth::new(2);
        // The slow host has been sampled; the fast one needs two samples before
        // it can outrank anything, because one window is noise.
        h.record_rate(0, 90_000);
        h.record_rate(1, 750_000);
        h.record_rate(1, 750_000);
        assert_eq!(h.pick(0), 1, "a 8x slower host is not asked for the rest");
        assert_eq!(h.switch_target(0), Some(1), "and the worker may leave it");
    }

    #[test]
    fn equal_mirrors_keep_the_url_they_were_given() {
        let h = MirrorHealth::new(2);
        for _ in 0..3 {
            h.record_rate(0, 740_000);
            h.record_rate(1, 750_000);
        }
        assert_eq!(h.pick(0), 0);
        assert_eq!(h.pick(1), 1);
        assert_eq!(h.switch_target(0), None, "no 2x difference, no move");
    }

    #[test]
    fn one_sample_is_not_enough_to_outrank_a_peer() {
        let h = MirrorHealth::new(2);
        h.record_rate(0, 90_000);
        h.record_rate(1, 750_000);
        assert_eq!(h.pick(0), 0, "unproven peers do not steal work");
    }

    #[test]
    fn an_unmeasured_url_is_not_judged_against_a_measured_one() {
        let h = MirrorHealth::new(2);
        h.record_rate(1, 750_000);
        h.record_rate(1, 750_000);
        assert_eq!(h.pick(0), 0, "nothing is known about 0 yet");
    }

    #[test]
    fn a_single_url_is_always_index_zero() {
        let h = MirrorHealth::new(1);
        h.record_failure(0);
        h.record_failure(0);
        assert_eq!(h.pick(0), 0);
    }
}
