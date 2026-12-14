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

use reqwest::Client;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Streams one connection may carry. Only reached when the segment count exceeds
/// the connection cap.
pub const STREAMS_PER_CONN: usize = 4;

pub struct ConnPool {
    clients: Vec<Client>,
    gates: Vec<Arc<Semaphore>>,
    /// How many connections are allowed to carry traffic right now.
    open: AtomicUsize,
    max_open: usize,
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
            open: AtomicUsize::new(total),
            max_open: max_open.clamp(1, total),
        })
    }

    pub fn max_open(&self) -> usize {
        self.max_open
    }

    /// True when some connection is carrying nothing, i.e. a thief could open a
    /// download without stealing bandwidth from an existing stream.
    pub fn has_idle_connection(&self) -> bool {
        let n = self.open.load(Ordering::Relaxed).max(1);
        self.gates
            .iter()
            .take(n)
            .any(|g| g.available_permits() == STREAMS_PER_CONN)
    }

    /// Take a stream slot, preferring a socket carrying nothing over one already
    /// moving bytes. Waits only when every connection is full.
    pub async fn acquire(&self) -> (usize, Client, OwnedSemaphorePermit) {
        loop {
            let n = self.open.load(Ordering::Relaxed).max(1);
            let mut best: Option<(usize, usize, usize)> = None; // (index, free, busy)
            for (i, gate) in self.gates.iter().enumerate().take(n) {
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
}
