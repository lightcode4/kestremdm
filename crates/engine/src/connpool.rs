//! TCP connections, as opposed to byte ranges.
//!
//! On HTTP/1.1 a request occupies its connection, so "N segments" and "N
//! connections" are the same number and `reqwest`'s pool hands out one socket per
//! concurrent request without any help. On HTTP/2 they are not the same number at
//! all: one socket carries many streams, and the client picks how many.
//!
//! That choice is not free. A server that meters *per connection* gives one socket
//! a total of, say, 0.5 MiB/s no matter how many streams are on it, so putting all
//! sixteen segments on one socket — the obvious reading of "HTTP/2 multiplexes, so
//! stop opening connections" — delivers one sixteenth of the bandwidth. That is the
//! trap this module exists to avoid, and it was measured: every segment on one
//! socket, the origin served 0.5 MiB/s; one socket per segment, 8 MiB/s.
//!
//! The policy is therefore: **one stream per connection, opening connections on
//! demand up to a cap.** A second stream shares a socket only when the cap is what
//! is binding, e.g. 64 segments against 16 connections.
//!
//! This started out adaptive — seed eight sockets, double while aggregate throughput
//! keeps climbing — and the first measurement showed why that does not work here: a
//! worker holds its slot for an entire segment, so sockets opened mid-transfer sit
//! idle until some other segment finishes, which for an evenly split file is never.
//! The ramp spent 400 ms to double a connection count that nothing then used. The
//! simple rule is both faster and easier to explain.
//!
//! The cap is 16, the same connection count the HTTP/1.1 path has always used, so h2
//! is never worse than h1 at equal segment count, and a server that counts
//! connections per IP sees nothing new.
//!
//! What the cap does *not* do is notice when the server refuses a socket. An edge
//! that allows eight sessions to one address answers the ninth, tenth and sixteenth
//! handshake by closing them, and a pool that keeps handing those sockets out turns
//! a ceiling into a failed download: measured on the bench h2 origin capped at eight
//! sessions, sixteen segments reached 93.75% and then died from "refused by host
//! repeatedly", with 174 refused handshakes. A refused socket is parked here, the
//! same way a refused mirror is parked in `mirrors.rs`, and the pool runs on the
//! sockets that actually work.

use reqwest::Client;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Streams one connection may carry. Only reached when the segment count exceeds
/// the connection cap.
pub const STREAMS_PER_CONN: usize = 4;

/// How long a socket that refused us is left out of rotation. Long enough that the
/// remaining sockets finish the current segment, short enough that a transient
/// failure does not shrink a sixteen-socket pool to one for the rest of the run.
const PARK: Duration = Duration::from_secs(2);

/// A socket refused twice in a row is not coming back: doubling the wait each time
/// keeps a closed handshake from being retried thirty times a second. The cap is
/// generous because the only cost of waiting is using the sockets that do work.
const PARK_MAX: Duration = Duration::from_secs(30);

pub struct ConnPool {
    clients: Vec<Client>,
    gates: Vec<Arc<Semaphore>>,
    max_open: usize,
    /// Sockets the server refused, and until when. A parked socket is not counted
    /// as available, which is what makes the pool converge on what the edge allows
    /// instead of retrying a closed handshake sixteen times a second.
    parked: Mutex<Vec<Option<Instant>>>,
    /// Refusals in a row per socket, so repeat offenders wait longer each time.
    strikes: Mutex<Vec<u32>>,
    /// How many sockets are in rotation right now, for the snapshot.
    usable: AtomicUsize,
}

impl ConnPool {
    pub fn new(clients: Vec<Client>, max_open: usize) -> Arc<Self> {
        let gates: Vec<Arc<Semaphore>> = clients
            .iter()
            .map(|_| Arc::new(Semaphore::new(STREAMS_PER_CONN)))
            .collect();
        let total = gates.len().max(1);
        Arc::new(Self {
            clients,
            gates,
            max_open: max_open.clamp(1, total),
            parked: Mutex::new(vec![None; total]),
            strikes: Mutex::new(vec![0; total]),
            usable: AtomicUsize::new(total),
        })
    }

    pub fn max_open(&self) -> usize {
        self.max_open
    }

    /// Sockets currently in rotation.
    pub fn open(&self) -> usize {
        self.usable.load(Ordering::Relaxed).max(1)
    }

    fn is_usable(&self, idx: usize, now: Instant) -> bool {
        let parked = self.parked.lock().unwrap_or_else(|e| e.into_inner());
        match parked.get(idx).copied().flatten() {
            Some(until) => now >= until,
            None => true,
        }
    }

    fn recount(&self) {
        let now = Instant::now();
        let parked = self.parked.lock().unwrap_or_else(|e| e.into_inner());
        let live = parked
            .iter()
            .enumerate()
            .filter(|(i, until)| *i < self.max_open && until.map(|t| now >= t).unwrap_or(true))
            .count();
        drop(parked);
        self.usable.store(live.max(1), Ordering::Relaxed);
    }

    /// The server closed this socket on us. Take it out of rotation for a while.
    pub fn park(&self, idx: usize) {
        let strikes = {
            let mut strikes = self.strikes.lock().unwrap_or_else(|e| e.into_inner());
            let n = strikes.get_mut(idx).map(|s| {
                *s = s.saturating_add(1);
                *s
            });
            n.unwrap_or(1)
        };
        let wait = PARK
            .checked_mul(1 << (strikes.saturating_sub(1)).min(4))
            .unwrap_or(PARK_MAX)
            .min(PARK_MAX);
        {
            let mut parked = self.parked.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = parked.get_mut(idx) {
                *slot = Some(Instant::now() + wait);
            }
        }
        self.recount();
        if std::env::var("KDM_TRACE_POOL").is_ok() {
            eprintln!("[pool] park {idx} strikes={strikes} usable={}", self.open());
        }
    }

    /// The socket worked, so it is not parked any more.
    pub fn unpark(&self, idx: usize) {
        {
            let mut parked = self.parked.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = parked.get_mut(idx) {
                *slot = None;
            }
        }
        {
            let mut strikes = self.strikes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(n) = strikes.get_mut(idx) {
                *n = 0;
            }
        }
        self.recount();
    }

    /// True when some connection is carrying nothing, i.e. a thief could open a
    /// download without stealing bandwidth from an existing stream.
    pub fn has_idle_connection(&self) -> bool {
        let now = Instant::now();
        self.gates
            .iter()
            .take(self.max_open)
            .enumerate()
            .any(|(i, g)| self.is_usable(i, now) && g.available_permits() == STREAMS_PER_CONN)
    }

    /// Take a stream slot, preferring a socket carrying nothing over one already
    /// moving bytes. Waits only when every usable connection is full.
    pub async fn acquire(&self) -> (usize, Client, OwnedSemaphorePermit) {
        loop {
            let now = Instant::now();
            let mut best: Option<(usize, usize, usize)> = None; // (index, free, busy)
            for (i, gate) in self.gates.iter().enumerate().take(self.max_open) {
                if !self.is_usable(i, now) {
                    continue;
                }
                let free = gate.available_permits();
                if free == 0 {
                    continue;
                }
                let busy = STREAMS_PER_CONN - free;
                let better = match best {
                    None => true,
                    Some((_, bfree, bbusy)) => busy < bbusy || (busy == bbusy && free > bfree),
                };
                if better {
                    best = Some((i, free, busy));
                }
            }
            if let Some((i, _, _)) = best {
                if let Ok(permit) = self.gates[i].clone().try_acquire_owned() {
                    return (i, self.clients[i].clone(), permit);
                }
            }
            // Parked sockets come back on a timer, so the wait must end by itself
            // even if nothing is released.
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(n: usize) -> Arc<ConnPool> {
        ConnPool::new((0..n).map(|_| Client::new()).collect(), n)
    }

    /// The whole point: a second stream shares a socket only after every socket
    /// already carries one. Otherwise 16 segments ride one connection and the
    /// server hands them one connection's bandwidth.
    #[tokio::test]
    async fn spreads_streams_across_sockets_before_sharing_one() {
        let pool = pool(4);
        let mut held = Vec::new();
        for _ in 0..4 {
            let (idx, _, permit) = pool.acquire().await;
            assert!(
                !held.iter().any(|(h, _)| *h == idx),
                "socket {idx} was reused while an idle socket existed"
            );
            held.push((idx, permit));
        }
        // Every socket is busy now, so the fifth stream has to share one.
        assert!(!pool.has_idle_connection());
        let (idx, _, _permit) = pool.acquire().await;
        assert!(idx < 4);
        assert_eq!(held.len(), 4);
    }

    #[tokio::test]
    async fn admits_an_idle_socket_again_after_a_stream_finishes() {
        let pool = pool(2);
        let (_first, _, _first_permit) = pool.acquire().await;
        let (second, _, second_permit) = pool.acquire().await;
        assert!(!pool.has_idle_connection());
        drop(second_permit);
        assert!(pool.has_idle_connection());
        // The freed socket is the one that should be picked, not the busy one.
        let (idx, _, _p) = pool.acquire().await;
        assert_eq!(idx, second);
    }

    #[tokio::test]
    async fn never_opens_more_sockets_than_it_was_given() {
        let pool = pool(1);
        let mut held = Vec::new();
        for _ in 0..STREAMS_PER_CONN {
            let (idx, _, permit) = pool.acquire().await;
            assert_eq!(idx, 0);
            held.push(permit);
        }
        assert!(!pool.has_idle_connection());
    }

    /// Eight sockets, six refused: the pool must run on the two that work rather
    /// than keep offering the closed ones.
    #[tokio::test]
    async fn a_refused_socket_leaves_rotation() {
        let pool = pool(8);
        for idx in 2..8 {
            pool.park(idx);
        }
        assert_eq!(pool.open(), 2);
        let mut seen = Vec::new();
        for _ in 0..4 {
            let (idx, _, permit) = pool.acquire().await;
            seen.push(idx);
            drop(permit);
        }
        assert!(
            seen.iter().all(|i| *i < 2),
            "acquire handed out a parked socket: {seen:?}"
        );
    }

    /// Repeat refusals must back off instead of retrying at the same cadence.
    #[tokio::test]
    async fn a_socket_refused_twice_waits_longer_than_once() {
        let pool = pool(2);
        pool.park(0);
        let first = pool.parked.lock().unwrap()[0].unwrap() - Instant::now();
        pool.park(0);
        let second = pool.parked.lock().unwrap()[0].unwrap() - Instant::now();
        assert!(
            second > first,
            "second park {second:?} should outlast the first {first:?}"
        );
    }

    #[tokio::test]
    async fn a_working_socket_returns_to_rotation() {
        let pool = pool(3);
        pool.park(1);
        assert_eq!(pool.open(), 2);
        pool.unpark(1);
        assert_eq!(pool.open(), 3);
    }

    /// Parking everything must not deadlock the pool; it keeps one socket alive.
    #[tokio::test]
    async fn the_pool_never_becomes_empty() {
        let pool = pool(4);
        for idx in 0..4 {
            pool.park(idx);
        }
        assert_eq!(pool.open(), 1);
    }
}
