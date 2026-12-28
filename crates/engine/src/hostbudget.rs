//! How many connections this engine is allowed to have open to one host at once.
//!
//! Every task opens sixteen connections. One task is fine; four tasks against the
//! same host open sixty-four, and a CDN edge with a per-IP connection ceiling
//! answers the excess with a reset. Measured on the bench origin with a ceiling
//! of 16, four concurrent downloads of one 32 MB file ended with two of them
//! failing outright — the retry budget was spent on connections the server had
//! already refused.
//!
//! Capping at a fixed number is not the answer either: the same measurement with
//! no ceiling shows sixty-four connections going four times faster than sixteen.
//! The limit has to be discovered, which is what this does — additive increase
//! when connections are actually wanted, multiplicative decrease when the host
//! resets one.
//!
//! The signal is deliberately crude: a reset counts as pushback, a blocked worker
//! counts as demand. Both are things the engine already knows, and neither needs
//! the server to advertise anything.
//!
//! The first version grew on *every* blocked waiter, and that was wrong in a way
//! only a measurement shows: sixty-four requests arrive in the same millisecond,
//! sixteen are admitted, and the other forty-eight each raise the limit by one —
//! so the budget jumped 16 -> 64 before a single reset came back. Shrinking by
//! three quarters then landed at 48, still three times the real ceiling, and each
//! round of resets cost another round of retries until downloads failed anyway.
//! Growth is therefore paced. One step per `GROW_INTERVAL`, none for `HOLD` after
//! a reset — except before the first refusal, where the host has said nothing yet
//! and demand is simply met. Pacing a host that has never objected costs half the
//! throughput for no reason: measured at 16.1 s for four 32 MB downloads where the
//! unpaced engine took 8.1 s.
//!
//! The first shrink rule was wrong too, in a different direction. Shrinking by a
//! fraction on every reset meant a burst of nine refusals became nine successive
//! halvings, and the budget fell from 17 to 1-2 while the host was still happily
//! serving eight. Throughput died, workers timed out, and downloads failed at a
//! ceiling they should have settled under. What a burst of refusals actually
//! measures is the host's tolerance: seventeen attempted, nine refused, so eight
//! is the ceiling. The count is the answer, so the budget is now set to what the
//! host accepted rather than cut by a ratio and hoped over.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Where a host starts. Sixteen matches one task's segment count, so a single
/// download behaves exactly as it did before this existed.
const INITIAL_LIMIT: u32 = 16;

/// Never go past this, however permissive the host looks. Sixty-four open
/// connections to one host is already more than a browser would ever open.
const MAX_LIMIT: u32 = 64;

/// The fastest the limit may climb. A permissive host is discovered in about a
/// second of steady demand; a hostile one is never rushed into a burst it will
/// answer with resets.
const GROW_INTERVAL: Duration = Duration::from_millis(250);

/// After a reset, hold the limit still for this long. The workers that were just
/// refused are queued and would otherwise push it straight back up.
const HOLD: Duration = Duration::from_millis(700);

/// A host that has refused nothing for this long is treated as unknown again, and
/// the fast start is allowed once more. Otherwise a single refusal during startup
/// would keep this host on the slow ramp for the rest of the session.
const FORGET: Duration = Duration::from_secs(60);

/// A blocked worker re-checks the state this often even if nothing is released.
/// Waiting only on the notify meant a worker parked one slot short of demand slept
/// until some other segment finished — a whole segment, four seconds — and only
/// then asked to grow. Measured at a ceiling of exactly thirty-two: 12.0 s where
/// the same work took 8.3 s, all of it one stranded segment waiting for a slot that
/// the growth rule was allowed to create the whole time.
const WAKE: Duration = Duration::from_millis(100);

/// Resets arriving inside this window belong to one burst and are counted
/// together. Seventeen connections attempted with nine refused says the ceiling
/// is eight; nine separate shrinks in a row say the budget is eight too low.
const BURST_WINDOW: Duration = Duration::from_millis(400);

/// How often the yield probe looks at the byte counter.
const SAMPLE_EVERY: Duration = Duration::from_millis(250);

/// A host that hands the address one bucket is not refusing anything, so the
/// refusal signal above never fires — the requests simply get slower as more
/// connections open. Measured on `proof.ovh.net`: one stream moved 3.7 MB/s,
/// sixteen moved 0.75 MB/s, and the bench origin reproduces it exactly (8 MiB/s
/// shared, -17% per extra connection: 1 socket 7.8 MiB/s, 16 sockets 2.2 MiB/s).
/// Sixteen segments against that origin finish in 7.29 s where one finishes in
/// 2.15 s, and nothing in the responses says why.
///
/// The only way to tell "per-connection meter" from "one bucket for the address"
/// is to run both and compare, so this probes: hold the current throughput, drop
/// to half the connections for `PROBE_WINDOW`, and keep the smaller pool if it was
/// within `PROBE_KEEP` of the larger one. A per-connection meter loses half its
/// bandwidth in that window and the probe is reverted; a shared bucket loses
/// nothing and a second probe halves again.
const PROBE_WINDOW: Duration = Duration::from_millis(700);

/// The smaller pool is kept when it delivers at least this share of the larger
/// one's throughput. 0.85 leaves room for sample noise without rewarding a real
/// loss.
const PROBE_KEEP: f64 = 0.85;

/// Below this many connections a probe costs more than it can save. A host that
/// has already given up a pool is allowed down to two: there the halving rule
/// stops of its own accord, because half of two rounds back up to two.
const PROBE_MIN_LIMIT: u32 = 6;

/// Probes only pay off on transfers that last. This many seconds of work must
/// remain, estimated from the expected size and the measured rate — a 16 MB file
/// moving at 8 MiB/s never probes, the same file at 2 MiB/s does.
///
/// Halved once a probe has been kept: the second question is being asked of a
/// host that already said yes, and the descent 16 -> 8 -> 4 has to fit inside a
/// 16 MB transfer or the answer arrives after the file does.
const PROBE_HORIZON: f64 = 4.0;

/// How many times one host may be probed back before the answer is taken as
/// final. Sixteen -> eight -> four -> two is three probes.
const PROBE_MAX: u8 = 3;

/// A host that lost bandwidth when probed is left alone this long.
const TRUSTED: Duration = Duration::from_secs(120);

/// How long after a reset the probe stays quiet. A refusal is the host saying out
/// loud that it is limiting us; the probe exists for the hosts that only imply it.
const REFUSAL_QUIET: Duration = Duration::from_secs(10);

/// How long a stored host profile is trusted before the live measurements get
/// to overrule it. Knowledge about a CDN's metering decays: a limit learned last
/// week is a good starting point and a bad ceiling, so it is released rather
/// than kept for the life of the process.
const SEED_HOLD: Duration = Duration::from_secs(120);

/// A host that stops answering is a different signal from one that refuses.
/// Measured on `proof.ovh.net`: sixteen sockets moved 12.2 MiB/s for eight
/// seconds and then the address was simply ignored — no reset, no error, no
/// bytes. The pool has to come down on that evidence too, but a silence is not
/// a per-connection refusal, so it shrinks the ceiling rather than resetting it.
///
/// Two workers hitting the same silent socket must not halve the pool twice, so
/// the first one in cooldown is the only one that counts.
const SILENCE_COOLDOWN: Duration = Duration::from_secs(2);

/// Growth after a silence waits this long. Long enough that the retry does not
/// re-open the pool that just went quiet, short enough that a host which only
/// hiccuped gets its bandwidth back inside the same transfer.
const SILENCE_QUIET: Duration = Duration::from_secs(6);

/// How long a ceiling lowered by silence holds before it is allowed to double.
///
/// Four seconds is long enough that the doubling cannot walk the pool back into
/// the size that provoked the silence before the host has shown it can carry it,
/// and short enough that a host which recovered is not punished for the rest of
/// the download. A second silence halves it again, so the cost of being wrong is
/// one more window, not a lost transfer.
const SILENCE_RECOVER: Duration = Duration::from_secs(4);

/// The budget for one host, shared by every task downloading from it.
#[derive(Debug)]
pub struct State {
    /// Connections currently allowed.
    pub limit: u32,
    /// Connections in use.
    pub in_flight: u32,
    /// When the limit last went up.
    pub grew_at: Option<Instant>,
    /// When the host last reset one of our connections.
    pub rejected_at: Option<Instant>,
    /// Connections we had open when the current run of refusals started.
    pub burst_base: u32,
    /// How many of them the host has refused so far in this run.
    pub burst_refused: u32,
    /// When the current run of refusals started.
    pub burst_started: Option<Instant>,
    /// Growth stops here when a yield probe found a smaller pool just as fast.
    pub ceiling: u32,
    /// Concurrency the probe wants right now; 0 when no probe is active. A worker
    /// whose rank is above this returns its segment and rejoins the queue.
    pub yield_cap: u32,
    /// When the host last stopped answering altogether, as opposed to refusing.
    pub silent_at: Option<Instant>,
    /// Growth is held off until here after a silence, so the pool does not climb
    /// straight back into the pool size that provoked it.
    pub quiet_until: Option<Instant>,
    /// When a ceiling that silence lowered may rise again.
    ///
    /// A silence says "this pool was too big a moment ago", not "this host can
    /// never take sixteen again". Leaving the halved ceiling in place for the rest
    /// of the transfer cost 4.1 s on a 32 MB file whose host came back after ten
    /// seconds — the transfer spent the remaining 24 MB at eight connections while
    /// the host was serving sixteen.
    pub recover_at: Option<Instant>,
}

impl Probe {
    fn note(&mut self, event: ProbeEvent) {
        if self.history.len() == 4 {
            self.history.pop_front();
        }
        self.history.push_back(event);
    }
}

/// What a host was last seen doing with concurrency, remembered across runs so
/// the second download does not repeat the first one's two-second experiment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    /// One bandwidth bucket for the whole address: more sockets buy nothing.
    Shared,
    /// Each connection metered on its own: the pool is worth its size.
    PerConnection,
}

impl ProfileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ProfileKind::Shared => "shared",
            ProfileKind::PerConnection => "per_conn",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "shared" => Some(ProfileKind::Shared),
            "per_conn" => Some(ProfileKind::PerConnection),
            _ => None,
        }
    }
}

/// What the throughput probe is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Too early, or not enough work left, to measure anything.
    Warm,
    /// Steady throughput recorded; the next tick may start a probe.
    Baseline,
    /// Running at `cap` connections, waiting for the window to close.
    Probing,
    /// The probe cost bandwidth. Nothing may probe this host until `until`.
    Trusted,
}

/// One decision the probe made, kept so the UI can say why the pool is the size
/// it is. A probe is invisible otherwise: the download just gets faster or slower.
#[derive(Debug, Clone)]
pub struct ProbeEvent {
    /// `engage`, `keep` or `revert`.
    pub kind: &'static str,
    /// Connections the pool had when the decision was taken.
    pub from: u32,
    /// Connections the pool has afterwards.
    pub to: u32,
    /// Throughput over the probe window, bytes/s. Zero for `engage`.
    pub bw_bps: u64,
}

/// What the probe is doing on this host, for the inspector.
#[derive(Debug, Clone)]
pub struct ProbeReport {
    /// `warm`, `baseline`, `probing` or `trusted`.
    pub phase: &'static str,
    /// Connections the probe is asking for right now; 0 when it is not running.
    pub yield_cap: u32,
    /// Probes taken on this host so far.
    pub probes: u8,
    /// Growth ceiling; equal to `max` when no probe has lowered it.
    pub ceiling: u32,
    pub max: u32,
    /// Rate over the most recent sample, bytes/s.
    pub bw_bps: u64,
    /// Newest last, capped at four.
    pub history: Vec<ProbeEvent>,
}

#[derive(Debug)]
struct Probe {
    phase: Phase,
    /// When a seeded ceiling stops being trusted. Set only by `seed`.
    seed_release: Option<Instant>,
    /// The last few decisions, newest last.
    history: std::collections::VecDeque<ProbeEvent>,
    until: Instant,
    /// Throughput before the probe, in bytes/s.
    anchor_bw: f64,
    /// Concurrency ceiling to restore if the probe is rejected.
    anchor_limit: u32,
    /// Bytes counted at the previous sample.
    last_bytes: u64,
    sampled_at: Instant,
    /// Rate over the most recent interval, bytes/s.
    bw: f64,
    probes: u8,
}

pub struct HostBudget {
    state: Mutex<State>,
    notify: Notify,
    max: u32,
    /// Every byte this host has moved, for the probe. An atomic because workers
    /// bump it per chunk.
    bytes: AtomicU64,
    /// Bytes this host is expected to move in total: the sum of the sizes of the
    /// transfers using it. The probe uses it to tell whether there is enough work
    /// left to be worth measuring.
    expected: AtomicU64,
    probe: Mutex<Probe>,
    /// The sampler is a task per host, started on first use.
    probing: AtomicBool,
    /// True when bytes have arrived since the last silence, so the next one is a
    /// new outage. Starts true: a transfer's first silence always counts.
    answered: AtomicBool,
    /// True while the ceiling a silence lowered is climbing back.
    climbing: AtomicBool,
    /// Workers waiting in `acquire`.
    queued: AtomicU32,
}

/// Counts a worker as queued until it is served or gives up waiting.
struct Queued<'a>(&'a AtomicU32);

impl<'a> Queued<'a> {
    fn new(count: &'a AtomicU32) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count)
    }
}

impl Drop for Queued<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Logs the state changes that decide how fast a host gets hammered. Off unless
/// `KDM_TRACE_BUDGET` is set, because a long queue would otherwise fill a console.
fn trace(msg: impl FnOnce() -> String) {
    if std::env::var_os("KDM_TRACE_BUDGET").is_some() {
        eprintln!("[budget] {}", msg());
    }
}

impl HostBudget {
    pub fn new() -> Self {
        Self::with_limits(INITIAL_LIMIT, MAX_LIMIT)
    }

    pub fn with_limits(initial: u32, max: u32) -> Self {
        let initial = initial.clamp(1, max.max(1));
        Self {
            state: Mutex::new(State {
                limit: initial,
                in_flight: 0,
                grew_at: None,
                rejected_at: None,
                burst_base: 0,
                burst_refused: 0,
                burst_started: None,
                ceiling: max.max(1),
                yield_cap: 0,
                silent_at: None,
                quiet_until: None,
                recover_at: None,
            }),
            notify: Notify::new(),
            max: max.max(1),
            bytes: AtomicU64::new(0),
            expected: AtomicU64::new(0),
            probe: Mutex::new(Probe {
                phase: Phase::Warm,
                until: Instant::now(),
                anchor_bw: 0.0,
                anchor_limit: 0,
                last_bytes: 0,
                sampled_at: Instant::now(),
                bw: 0.0,
                probes: 0,
                seed_release: None,
                history: std::collections::VecDeque::with_capacity(4),
            }),
            probing: AtomicBool::new(false),
            answered: AtomicBool::new(true),
            climbing: AtomicBool::new(false),
            queued: AtomicU32::new(0),
        }
    }

    pub fn limit(&self) -> u32 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).limit
    }

    /// Is there a connection to spare: one that is allowed, not open, and not
    /// already promised to a worker in the queue?
    pub fn has_room(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let limit = match state.yield_cap {
            0 => state.limit,
            cap => state.limit.min(cap),
        };
        state.in_flight + self.queued.load(Ordering::Relaxed) < limit
    }

    pub fn in_flight(&self) -> u32 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .in_flight
    }

    /// Start this budget from what a previous run learned about the host.
    ///
    /// A `shared` host starts at the pool size the last run settled on and skips
    /// the descent, so the second download from a bucket-metered CDN is fast from
    /// its first second. A `per_conn` host starts out trusted, because the probe
    /// already proved on this host that halving the pool costs bandwidth: asking
    /// again costs 700 ms and answers the same thing.
    pub fn seed(&self, kind: ProfileKind, limit: u32) {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut probe = self.probe.lock().unwrap_or_else(|e| e.into_inner());
        match kind {
            ProfileKind::Shared => {
                let cap = limit.clamp(1, self.max);
                state.ceiling = cap;
                state.limit = cap;
                state.yield_cap = 0;
                probe.phase = Phase::Baseline;
                probe.until = now;
                probe.seed_release = Some(now + SEED_HOLD);
                drop(probe);
                drop(state);
                trace(|| format!("seed: shared bucket, start at {cap} connections"));
            }
            ProfileKind::PerConnection => {
                probe.phase = Phase::Trusted;
                probe.until = now + TRUSTED;
                probe.seed_release = None;
                drop(probe);
                drop(state);
                trace(|| "seed: per-connection meter, no probe this run".to_string());
            }
        }
        self.notify.notify_waiters();
    }

    /// What this run learned, for the caller to store. `None` until the probe has
    /// reached a verdict on this host.
    pub fn profile(&self) -> Option<(ProfileKind, u32)> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let probe = self.probe.lock().unwrap_or_else(|e| e.into_inner());
        match probe.history.iter().rev().find(|e| e.kind != "engage") {
            Some(e) if e.kind == "keep" => Some((ProfileKind::Shared, state.ceiling)),
            Some(_) => Some((ProfileKind::PerConnection, self.max)),
            None => None,
        }
    }

    /// The probe's state and its last few decisions.
    pub fn probe_report(&self) -> ProbeReport {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let probe = self.probe.lock().unwrap_or_else(|e| e.into_inner());
        ProbeReport {
            phase: match probe.phase {
                Phase::Warm => "warm",
                Phase::Baseline => "baseline",
                Phase::Probing => "probing",
                Phase::Trusted => "trusted",
            },
            yield_cap: state.yield_cap,
            probes: probe.probes,
            ceiling: state.ceiling,
            max: self.max,
            bw_bps: probe.bw as u64,
            history: probe.history.iter().cloned().collect(),
        }
    }

    /// Wait for a connection slot.
    ///
    /// A blocked worker is the demand signal: the host is wanted harder than the
    /// current limit allows. Growth is capped to one step per `GROW_INTERVAL` and
    /// suppressed entirely for `HOLD` after a reset, so a burst of queued workers
    /// cannot jump the limit in one go.
    pub async fn acquire(self: &std::sync::Arc<Self>) -> BudgetPermit {
        let _queued = Queued::new(&self.queued);
        loop {
            // Register interest before looking at the state, so a release that
            // lands between the check and the await is not missed.
            let notified = self.notify.notified();
            tokio::pin!(notified);

            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.in_flight < state.limit {
                    state.in_flight += 1;
                    return BudgetPermit {
                        budget: self.clone(),
                        rank: state.in_flight,
                    };
                }
                let now = Instant::now();
                // Before the first refusal this host has said nothing about what
                // it tolerates, so demand is met as it arrives: two tasks asking
                // for thirty-two sockets should get thirty-two sockets without a
                // four-second ramp. The first refusal ends that and switches to
                // the paced rule.
                let untouched = state
                    .rejected_at
                    .map(|t| now.duration_since(t) >= FORGET)
                    .unwrap_or(true);
                let quiet = state.quiet_until.map(|t| now < t).unwrap_or(false);
                if quiet {
                    // Nothing to do but wait out the cooldown.
                } else if untouched && state.limit < self.max && state.limit < state.ceiling {
                    state.limit += 1;
                    state.grew_at = Some(now);
                    state.in_flight += 1;
                    let limit = state.limit;
                    let rank = state.in_flight;
                    drop(state);
                    trace(|| format!("grow -> {limit} (fast start)"));
                    return BudgetPermit {
                        budget: self.clone(),
                        rank,
                    };
                }

                let settled = state
                    .rejected_at
                    .map(|t| now.duration_since(t) >= HOLD)
                    .unwrap_or(true);
                let paced = state
                    .grew_at
                    .map(|t| now.duration_since(t) >= GROW_INTERVAL)
                    .unwrap_or(true);
                let quiet = state.quiet_until.map(|t| now < t).unwrap_or(false);
                if !quiet
                    && settled
                    && paced
                    && state.limit < self.max
                    && state.limit < state.ceiling
                {
                    state.limit += 1;
                    state.grew_at = Some(now);
                    state.in_flight += 1;
                    let limit = state.limit;
                    let rank = state.in_flight;
                    drop(state);
                    trace(|| format!("grow -> {limit} (demand)"));
                    return BudgetPermit {
                        budget: self.clone(),
                        rank,
                    };
                }
            }

            let _ = tokio::time::timeout(WAKE, notified).await;
        }
    }

    /// Start the throughput sampler for this host, once.
    ///
    /// A task rather than work in `acquire`, because the interesting case is the
    /// one where nothing is blocking: sixteen connections are open, none of them
    /// is refused, and the only symptom is that the bytes arrive slower.
    pub fn start_probe(self: &Arc<Self>) {
        if self.probing.swap(true, Ordering::Relaxed) {
            return;
        }
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SAMPLE_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let Some(budget) = weak.upgrade() else {
                    break;
                };
                budget.probe_step(Instant::now());
                drop(budget);
            }
        });
    }

    /// A worker moved bytes. Cheap enough to call per chunk: one relaxed add.
    ///
    /// Bytes arriving is also the only honest proof that a host which went quiet
    /// is answering again, so this is where the ceiling that `on_silence` halved
    /// earns its way back. A timer alone cannot do it: after the silence the pool
    /// sits below its shrunken limit, nothing asks for more sockets, and the
    /// halved ceiling would outlive the outage that caused it.
    pub fn note_bytes(&self, n: u64) {
        self.bytes.fetch_add(n, Ordering::Relaxed);
        // Bytes arrive: whatever silence was in progress is over, and the next
        // one is a new outage that may halve the pool again.
        self.answered.store(true, Ordering::Relaxed);
        if self.climbing.load(Ordering::Relaxed) {
            self.climb_back();
        }
    }

    fn climb_back(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let due = state.recover_at.map(|t| now >= t).unwrap_or(true);
        if !due {
            return;
        }
        if state.ceiling >= self.max {
            self.climbing.store(false, Ordering::Relaxed);
            state.recover_at = None;
            return;
        }
        state.ceiling = (state.ceiling * 2).min(self.max);
        state.recover_at = Some(now + SILENCE_RECOVER);
        let ceiling = state.ceiling;
        // Give back the sockets silence took, in one step: they were proven
        // working seconds ago and are being proven again right now, byte by byte.
        // Ramping one per grow interval would spend the rest of the transfer
        // re-climbing a hill that was never really about this host.
        state.limit = ceiling;
        // The host is talking, so the cooldown has no more to hold back.
        state.quiet_until = None;
        let done = ceiling >= self.max;
        drop(state);
        if done {
            self.climbing.store(false, Ordering::Relaxed);
        }
        trace(|| format!("silence: ceiling back up to {ceiling}"));
        self.notify.notify_waiters();
    }

    /// A transfer of this many bytes started (`+`) or ended (`-`) on this host.
    pub fn note_task(&self, delta: i64) {
        let prev = self.expected.load(Ordering::Relaxed);
        let next = if delta >= 0 {
            prev.saturating_add(delta as u64)
        } else {
            prev.saturating_sub((-delta) as u64)
        };
        self.expected.store(next, Ordering::Relaxed);
    }

    /// Concurrency the probe currently wants, or 0 when it wants all of it.
    pub fn yield_cap(&self) -> u32 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .yield_cap
    }

    /// Should this worker stop and rejoin the queue? Called at chunk boundaries,
    /// so it must stay a lock and a compare.
    pub fn should_yield(&self, rank: u32) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.yield_cap > 0 && rank > state.yield_cap
    }

    /// One step of the throughput probe. Split out from the spawned loop so the
    /// state machine can be tested without waiting on wall-clock time.
    fn probe_step(&self, now: Instant) {
        let mut probe = self.probe.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = self.bytes.load(Ordering::Relaxed);

        // A ceiling that came from a stored profile is a head start, not a fact.
        // Once it has had time to pay for itself, give growth its room back: a CDN
        // that metered per address last week may not this week, and pinning it to
        // four sockets would cost four times the download.
        if let Some(at) = probe.seed_release {
            if now >= at {
                probe.seed_release = None;
                // Only a *settled* budget with no measurement of its own is a seed's
                // to release. A probe that is mid-window owns the ceiling until it
                // rules, and a probe already kept this run is fresher evidence than
                // anything on disk.
                if probe.probes == 0 && probe.phase == Phase::Baseline {
                    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.ceiling < self.max {
                        state.ceiling = self.max;
                        drop(state);
                        trace(|| "seed: released, growth unblocked".to_string());
                    }
                }
            }
        }

        // Rate over the interval since the previous look, smoothed so one burst
        // does not decide the outcome.
        let dt = now.duration_since(probe.sampled_at).as_secs_f64();
        if dt > 0.0 {
            let instant = (bytes.saturating_sub(probe.last_bytes)) as f64 / dt;
            probe.bw = if probe.bw == 0.0 {
                instant
            } else {
                probe.bw * 0.5 + instant * 0.5
            };
        }
        probe.last_bytes = bytes;
        probe.sampled_at = now;

        let (limit, in_flight, rejected_at, ceiling, max) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                state.limit,
                state.in_flight,
                state.rejected_at,
                state.ceiling,
                self.max,
            )
        };

        match probe.phase {
            Phase::Warm => {
                // Wait for a real sample before believing any number.
                probe.phase = Phase::Baseline;
                probe.until = now + SAMPLE_EVERY * 4;
            }
            Phase::Baseline => {
                if now < probe.until || probe.probes >= PROBE_MAX {
                    return;
                }
                // A ceiling an earlier probe set is an invitation, not a stop:
                // the pool came down to `cap` and held the rate, so the next
                // probe may take it down again. Without this a successful keep
                // pinned the host at the first answer it gave — 16 went to 8,
                // and the transfer stayed at the eight-connection rate (4.67 s)
                // instead of walking down to the four-connection one (3.27 s).
                let measured = ceiling < max;
                let floor = if measured { 2 } else { PROBE_MIN_LIMIT };
                if limit < floor || in_flight + 1 < limit {
                    return;
                }
                // A recent reset already answers the question the probe would ask,
                // and answers it with the host's own words. Four downloads against a
                // per-IP connection ceiling spend the whole transfer being refused,
                // so probing there only costs the pool half its sockets for 700 ms
                // at a time: 9.75 s where the unprobed engine took 8.08 s.
                if let Some(at) = rejected_at {
                    if now.duration_since(at) < REFUSAL_QUIET {
                        return;
                    }
                }
                // Only probe when the transfer is long enough for a 0.7 s window
                // to be a rounding error. Estimated from what is still expected.
                let expected = self.expected.load(Ordering::Relaxed);
                let remaining = expected.saturating_sub(bytes) as f64;
                // A host that already gave up a pool and held its rate has earned
                // a shorter runway: the second question is cheaper to answer than
                // the first. Four windows is for asking blind.
                let horizon = if measured {
                    PROBE_HORIZON / 2.0
                } else {
                    PROBE_HORIZON
                };
                if remaining < horizon * probe.bw {
                    trace(|| {
                        format!(
                            "probe: no runway ({:.1} MB left at {:.2} MB/s)",
                            remaining / (1024.0 * 1024.0),
                            probe.bw / (1024.0 * 1024.0)
                        )
                    });
                    return;
                }
                let cap = (limit / 2).max(2);
                if cap >= limit {
                    return;
                }
                probe.anchor_bw = probe.bw;
                probe.anchor_limit = limit;
                probe.phase = Phase::Probing;
                probe.until = now + PROBE_WINDOW;
                let anchor = probe.anchor_bw;
                probe.note(ProbeEvent {
                    kind: "engage",
                    from: limit,
                    to: cap,
                    bw_bps: anchor as u64,
                });
                {
                    let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.yield_cap = cap;
                    // The ceiling has to come down with the cap, and it has to be
                    // the *cap* rather than the old limit: growth, including the
                    // pre-refusal fast start, is bounded by the ceiling alone, so a
                    // ceiling left at sixteen let eight workers regrow the limit to
                    // sixteen within one tick and the probe measured nothing.
                    state.ceiling = state.ceiling.min(cap);
                    // The limit comes down with the cap. Without this a worker that
                    // yielded to satisfy the probe immediately took a new permit and
                    // started the same segment again: sixteen workers yielded and
                    // re-acquired in lockstep and the download collapsed to a third
                    // of its speed (76 s where the unprobed engine took 7.3 s).
                    state.limit = state.limit.min(cap);
                    trace(|| format!("probe: yield to {cap} of {limit}"));
                }
                self.notify.notify_waiters();
            }
            Phase::Probing => {
                if now < probe.until {
                    return;
                }
                let kept = probe.bw >= probe.anchor_bw * PROBE_KEEP;
                let cap = {
                    let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.yield_cap
                };
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if kept {
                    // The smaller pool carried the same bytes. Keep it and let the
                    // next probe look for an even smaller one.
                    state.yield_cap = cap;
                    state.ceiling = cap;
                    // A probe's ceiling is a measurement, not a punishment: it does
                    // not get to creep back up on a timer.
                    state.recover_at = None;
                    state.limit = state.limit.min(cap);
                    probe.probes += 1;
                    let (was, now_bw) = (probe.anchor_limit, probe.bw);
                    probe.note(ProbeEvent {
                        kind: "keep",
                        from: was,
                        to: cap,
                        bw_bps: now_bw as u64,
                    });
                    probe.phase = Phase::Baseline;
                    probe.until = now + SAMPLE_EVERY * 4;
                    drop(state);
                    trace(|| format!("probe: keep {cap} ({} B/s)", probe.bw as u64));
                } else {
                    // Those connections were doing real work. Take the ceiling off
                    // and leave this host alone for a while.
                    state.yield_cap = 0;
                    state.ceiling = self.max;
                    state.recover_at = None;
                    // A rejected probe means the connections were earning their
                    // bandwidth, so the limit goes straight back where it was.
                    state.limit = probe.anchor_limit.min(state.ceiling);
                    state.grew_at = None;
                    drop(state);
                    let (was, now_bw) = (probe.anchor_limit, probe.bw);
                    probe.note(ProbeEvent {
                        kind: "revert",
                        from: cap,
                        to: was,
                        bw_bps: now_bw as u64,
                    });
                    probe.phase = Phase::Trusted;
                    probe.until = now + TRUSTED;
                    trace(|| {
                        format!(
                            "probe: revert to {} ({} B/s)",
                            probe.anchor_limit, probe.bw as u64
                        )
                    });
                }
                self.notify.notify_waiters();
            }
            Phase::Trusted => {
                if now >= probe.until {
                    probe.phase = Phase::Warm;
                    probe.probes = 0;
                    probe.bw = 0.0;
                }
            }
        }
    }

    /// The host reset a connection we opened. Back off.
    /// The host stopped answering: not refused, not slow, silent. The bytes that
    /// did arrive were at a rate this pool size apparently cannot sustain, so the
    /// ceiling comes down to half of it and growth pauses for a few seconds.
    ///
    /// Unlike `on_rejection`, the ceiling is *not* reset to the maximum. A refusal
    /// during a probe is our own doing and the probe should be free to try again;
    /// a silence is the host saying something about the pool itself.
    pub fn on_silence(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        // One outage, one halving. The workers that notice it are spread over
        // seconds — a retry has to hit a read deadline before it counts — so a
        // window longer than the cooldown used to halve the pool again for the
        // same dead host: sixteen to eight at the first deadline, eight to four
        // at the next, and the transfer paid for its tail at two sockets while
        // the host was only hours... seconds into a routine punishment window.
        // Only bytes reset this: they are the one thing a silent host cannot fake.
        let fresh = self.answered.swap(false, Ordering::Relaxed);
        state.silent_at = Some(now);
        state.quiet_until = Some(now + SILENCE_QUIET);
        if !fresh {
            let at = state.limit;
            drop(state);
            trace(|| format!("silence: still quiet, pool held at {at}"));
            self.notify.notify_waiters();
            return;
        }
        let before = state.limit;
        let ceiling = (state.limit / 2).max(2).min(self.max);
        state.ceiling = ceiling;
        state.limit = state.limit.min(ceiling);
        state.yield_cap = 0;
        // The ceiling can come back, but only on evidence, and not instantly: a
        // host that accepts a connection and then says nothing must not be met by
        // a regrown pool the moment it accepts. `note_bytes` supplies the
        // evidence, and this is the floor it has to clear.
        state.recover_at = Some(now + SILENCE_COOLDOWN);
        let after = state.limit;
        drop(state);
        self.climbing.store(true, Ordering::Relaxed);
        trace(|| format!("silence: shrink {before} -> {after} (host stopped answering)"));
        self.notify.notify_waiters();
    }

    pub fn on_rejection(&self) {
        // A reset that arrives before this host has delivered a single byte is
        // the accept queue, not a meter. Opening sixteen sockets into a listen
        // backlog of five is refused by the kernel long before any per-address
        // policy is consulted, and answering that with a shrunken pool costs the
        // whole ramp back: measured on a shaped 80 ms origin, sixteen segments
        // took 28.17 s while halving itself to eight and 23.73 s once the
        // refusals stopped being read as a ceiling. A host that refuses while
        // bytes have never flowed is retried by the segment loop on its own
        // budget, which is bounded and gives up with an error.
        if self.bytes.load(Ordering::Relaxed) == 0 {
            trace(|| "rejection with no bytes yet: cold start, ceiling untouched".to_string());
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let new_burst = state
            .burst_started
            .map(|t| now.duration_since(t) >= BURST_WINDOW)
            .unwrap_or(true);
        if new_burst {
            // Freeze what was open at the start of the burst. Everything refused
            // from here is subtracted from that number, which lands on the
            // ceiling in one burst instead of over several.
            state.burst_started = Some(now);
            state.burst_base = state.in_flight.max(state.limit);
            state.burst_refused = 0;
        }
        state.burst_refused += 1;
        let before = state.limit;
        // Never lose more than half the budget in one burst. The refusal count is
        // honest about how many were turned away, but the origin's own "still
        // live" count lags an aborted connection by a moment, so a burst can
        // report more refusals than were really in excess. Half is recoverable in
        // a second of growth; a drop to one is a stalled download.
        let counted = state.burst_base.saturating_sub(state.burst_refused).max(1);
        let tolerated = counted.max(state.burst_base / 2);
        // A reset never raises the limit.
        state.limit = tolerated.min(state.limit);
        // `in_flight` is deliberately left alone. The first version clamped it
        // down to the new limit, which made the counter disagree with the sockets
        // actually open: permits still held were un-counted, the next acquire saw
        // a "free" slot, and the engine kept hammering a host that was refusing
        // it — 188 refusals at a ceiling of eight with a budget reading 1.
        state.rejected_at = Some(now);
        // A refusal is a stronger signal than a probe's guess, and the probe's
        // ceiling would otherwise keep the limit pinned where it started.
        state.yield_cap = 0;
        state.ceiling = self.max;
        state.recover_at = None;
        let after = state.limit;
        drop(state);
        trace(|| format!("shrink {before} -> {after} (burst refused)"));
        self.notify.notify_waiters();
    }
}

impl Default for HostBudget {
    fn default() -> Self {
        Self::new()
    }
}

/// Held for as long as a connection is open.
pub struct BudgetPermit {
    budget: std::sync::Arc<HostBudget>,
    /// Position in the queue at the moment this permit was taken, 1-based. A
    /// probe keeps the lowest ranks and asks the rest to yield.
    pub rank: u32,
}

impl Drop for BudgetPermit {
    fn drop(&mut self) {
        let mut state = self.budget.state.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight = state.in_flight.saturating_sub(1);
        drop(state);
        self.budget.notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn a_single_worker_never_waits() {
        let budget = Arc::new(HostBudget::with_limits(4, 8));
        let a = budget.acquire().await;
        let b = budget.acquire().await;
        assert_eq!(budget.in_flight(), 2);
        drop(a);
        drop(b);
        assert_eq!(budget.in_flight(), 0);
        assert_eq!(budget.limit(), 4, "no contention, so no growth");
    }

    #[tokio::test]
    async fn waiting_workers_raise_the_limit_instead_of_blocking_forever() {
        let budget = Arc::new(HostBudget::with_limits(2, 8));
        let _a = budget.acquire().await;
        let _b = budget.acquire().await;
        // Both slots are taken; this one is admitted by growing the limit.
        let _c = tokio::time::timeout(Duration::from_secs(1), budget.acquire())
            .await
            .expect("a waiting worker must be admitted by growth");
        assert_eq!(budget.limit(), 3);
        assert_eq!(budget.in_flight(), 3);
    }

    /// The bug the first version shipped with: forty-eight queued workers each
    /// raised the limit, so it reached the maximum before the host had a chance
    /// to say no.
    #[tokio::test]
    async fn a_burst_of_waiters_cannot_jump_the_limit() {
        let budget = Arc::new(HostBudget::with_limits(2, 64));
        let _a = budget.acquire().await;
        let _b = budget.acquire().await;
        // Eight workers block at the same instant. Inside one growth interval at
        // most one of them may raise the limit, whatever the queue depth.
        let mut joins = Vec::new();
        for _ in 0..8 {
            let b = budget.clone();
            joins.push(tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_millis(120), b.acquire()).await;
            }));
        }
        for j in joins {
            let _ = j.await;
        }
        assert!(
            budget.limit() <= 3,
            "a burst jumped the budget to {}",
            budget.limit()
        );
    }

    #[tokio::test]
    async fn growth_stops_at_the_ceiling() {
        let budget = Arc::new(HostBudget::with_limits(2, 3));
        let a = budget.acquire().await;
        let b = budget.acquire().await;
        let _c = budget.acquire().await;
        assert_eq!(budget.limit(), 3);
        // Fourth is not admitted until one is released, because 3 is the maximum.
        assert!(
            tokio::time::timeout(Duration::from_millis(400), budget.acquire())
                .await
                .is_err()
        );
        drop(a);
        assert!(
            tokio::time::timeout(Duration::from_millis(500), budget.acquire())
                .await
                .is_ok()
        );
        drop(b);
    }

    #[tokio::test]
    async fn a_lone_reset_costs_one_connection() {
        let budget = Arc::new(HostBudget::with_limits(16, 64));
        // The host has been delivering; this refusal is about the pool.
        budget.note_bytes(MIB);
        budget.on_rejection();
        // Sixteen open, one refused: the host tolerated fifteen.
        assert_eq!(budget.limit(), 15);
    }

    /// A reset before a single byte has arrived is the accept queue, not the
    /// host measuring us: sixteen sockets into a listen backlog of five are
    /// refused by the kernel. Halving the pool for that costs the entire ramp
    /// back, so this refusal must leave the ceiling where it was.
    #[tokio::test]
    async fn a_refusal_before_any_bytes_does_not_shrink_the_pool() {
        let budget = Arc::new(HostBudget::with_limits(16, 64));
        for _ in 0..8 {
            budget.on_rejection();
        }
        assert_eq!(budget.limit(), 16, "cold-start resets are not a ceiling");
        // Once bytes flow, the same refusal means what it always meant.
        budget.note_bytes(MIB);
        budget.on_rejection();
        assert!(budget.limit() < 16, "a real refusal still shrinks");
    }

    /// The behaviour that matters: a burst of refusals must land on the ceiling
    /// once, not walk down through it.
    #[tokio::test]
    async fn a_burst_of_refusals_lands_on_what_the_host_accepted() {
        let budget = Arc::new(HostBudget::with_limits(16, 64));
        let mut held = Vec::new();
        for _ in 0..16 {
            held.push(budget.acquire().await);
        }
        budget.note_bytes(8 * MIB);
        // Eight of the sixteen were refused; eight were served.
        for _ in 0..8 {
            budget.on_rejection();
        }
        assert_eq!(budget.limit(), 8);
        assert_eq!(budget.in_flight(), 16, "held permits stay counted");
    }

    #[tokio::test]
    async fn a_later_burst_is_measured_from_its_own_start() {
        let budget = Arc::new(HostBudget::with_limits(8, 64));
        budget.note_bytes(MIB);
        budget.on_rejection();
        assert_eq!(budget.limit(), 7);
        // Past the window, the next refusal starts a fresh burst rather than
        // subtracting from the old one and collapsing the budget.
        tokio::time::sleep(BURST_WINDOW + Duration::from_millis(50)).await;
        budget.on_rejection();
        assert_eq!(budget.limit(), 6, "one more connection, not a cascade");
    }

    #[tokio::test]
    async fn the_budget_does_not_grow_back_while_holding() {
        let budget = Arc::new(HostBudget::with_limits(2, 8));
        budget.note_bytes(MIB);
        budget.on_rejection(); // 2 -> 1, hold starts
        let _held = budget.acquire().await;
        // At the limit, but the reset just happened: a waiter must block rather
        // than immediately undoing the backoff.
        assert!(
            tokio::time::timeout(Duration::from_millis(200), budget.acquire())
                .await
                .is_err()
        );
        assert_eq!(budget.limit(), 1);
    }

    #[tokio::test]
    async fn shrinking_below_in_flight_does_not_over_admit() {
        let budget = Arc::new(HostBudget::with_limits(8, 16));
        let mut held = Vec::new();
        for _ in 0..8 {
            held.push(budget.acquire().await);
        }
        assert_eq!(budget.in_flight(), 8);
        budget.note_bytes(MIB);
        budget.on_rejection(); // limit 7, eight still held
                               // The held permits keep working and stay counted; nothing new is admitted
                               // until the number in flight drops below the new limit.
        assert!(
            tokio::time::timeout(Duration::from_millis(200), budget.acquire())
                .await
                .is_err()
        );
        drop(held.pop());
        drop(held.pop());
        assert!(
            tokio::time::timeout(Duration::from_millis(500), budget.acquire())
                .await
                .is_ok()
        );
    }

    // ---- throughput probe -------------------------------------------------
    //
    // These drive `probe_step` with fabricated instants instead of waiting on the
    // spawned loop, so the state machine is tested in milliseconds.

    const MIB: u64 = 1 << 20;

    async fn saturated(limit: u32) -> (Arc<HostBudget>, Vec<BudgetPermit>) {
        let budget = Arc::new(HostBudget::with_limits(limit, 64));
        let mut held = Vec::new();
        for _ in 0..limit {
            held.push(budget.acquire().await);
        }
        (budget, held)
    }

    /// A file with no runway must not spend 700 ms of the transfer on a probe.
    #[tokio::test]
    async fn a_probe_is_skipped_when_the_file_is_too_short_to_pay_for_it() {
        let (budget, _held) = saturated(16).await;
        let t0 = Instant::now();
        budget.probe_step(t0);

        // 4 MiB expected, arriving at 8 MiB/s: four windows is 32 MiB of work
        // that does not exist.
        budget.note_task(4 * MIB as i64);
        let mut t = t0;
        for _ in 0..6 {
            t += SAMPLE_EVERY;
            budget.note_bytes(8 * MIB / 4);
            budget.probe_step(t);
        }

        assert_eq!(
            budget.yield_cap(),
            0,
            "the probe fired on a file with no runway"
        );
        assert_eq!(budget.limit(), 16);
    }

    /// Half the pool, same rate: the smaller pool is kept and stays in force.
    #[tokio::test]
    async fn a_half_pool_that_carries_the_same_rate_is_kept() {
        let (budget, _held) = saturated(16).await;
        let t0 = Instant::now();
        budget.probe_step(t0);
        budget.note_task(4096 * MIB as i64);

        let mut t = t0;
        for _ in 0..5 {
            t += SAMPLE_EVERY;
            budget.note_bytes(8 * MIB / 4);
            budget.probe_step(t);
        }

        assert_eq!(budget.yield_cap(), 8, "the probe never engaged");
        assert_eq!(budget.limit(), 8, "the limit did not follow the cap");
        assert!(
            budget.should_yield(9),
            "a worker above the cap kept its slot"
        );
        assert!(!budget.should_yield(8), "the cap itself was told to yield");

        // The window closes with the rate unchanged.
        t += PROBE_WINDOW;
        budget.note_bytes(8 * MIB * 7 / 10);
        budget.probe_step(t);

        assert_eq!(budget.limit(), 8, "a held rate was thrown away");
        assert_eq!(budget.yield_cap(), 8);
        assert!(budget.should_yield(9));
    }

    /// If the rate collapses with half the pool, those connections were earning
    /// their bandwidth. Put them back and leave the host alone.
    #[tokio::test]
    async fn a_half_pool_that_starves_the_transfer_is_given_back() {
        let (budget, _held) = saturated(16).await;
        let t0 = Instant::now();
        budget.probe_step(t0);
        budget.note_task(4096 * MIB as i64);

        let mut t = t0;
        for _ in 0..5 {
            t += SAMPLE_EVERY;
            budget.note_bytes(8 * MIB / 4);
            budget.probe_step(t);
        }
        assert_eq!(budget.yield_cap(), 8);

        t += PROBE_WINDOW;
        budget.note_bytes(MIB / 2);
        budget.probe_step(t);

        assert_eq!(budget.yield_cap(), 0, "a losing probe stayed in force");
        assert_eq!(budget.limit(), 16, "the pool did not grow back");
        assert!(!budget.should_yield(16));
    }

    /// A pool that held its rate is probed again, and the descent continues
    /// while each smaller pool keeps up: 16 -> 8 -> 4 -> 2, then it stops,
    /// because two is the floor of the halving rule.
    #[tokio::test]
    async fn a_kept_pool_is_probed_again_until_it_stops_halving() {
        let (budget, _held) = saturated(16).await;
        let t0 = Instant::now();
        budget.probe_step(t0);
        budget.note_task(4096 * MIB as i64);

        // A steady 8 MiB/s, fed one interval at a time.
        let mut t = t0;
        let feed = |t: &mut Instant| {
            *t += SAMPLE_EVERY;
            budget.note_bytes(2 * MIB);
            budget.probe_step(*t);
        };

        for _ in 0..5 {
            feed(&mut t);
        }
        assert_eq!(budget.yield_cap(), 8, "the first probe never engaged");

        // Close the window on the same rate: 8 is kept.
        t += PROBE_WINDOW;
        budget.note_bytes(14 * MIB);
        budget.probe_step(t);
        assert_eq!(budget.limit(), 8, "the first keep did not stick");

        // Baseline again, then a second probe has to fire on its own.
        for _ in 0..5 {
            feed(&mut t);
        }
        assert_eq!(budget.yield_cap(), 4, "a kept pool was never probed again");

        t += PROBE_WINDOW;
        budget.note_bytes(14 * MIB);
        budget.probe_step(t);
        assert_eq!(budget.limit(), 4, "the second keep did not stick");

        for _ in 0..5 {
            feed(&mut t);
        }
        assert_eq!(budget.yield_cap(), 2, "the descent stopped at four");

        t += PROBE_WINDOW;
        budget.note_bytes(14 * MIB);
        budget.probe_step(t);
        assert_eq!(budget.limit(), 2);

        // Two is the floor: halving it again would be one connection, and the
        // probe does not go there.
        for _ in 0..8 {
            feed(&mut t);
        }
        assert_eq!(budget.limit(), 2, "the probe went below two connections");
    }

    /// A host that metered per address last run starts this run at the pool size
    /// that worked, so the second download does not pay for the first one's
    /// experiment.
    #[tokio::test]
    async fn a_silent_host_takes_the_ceiling_down_and_holds_it_there() {
        let (budget, _held) = saturated(16).await;
        assert_eq!(budget.limit(), 16);
        budget.on_silence();
        assert_eq!(budget.limit(), 8, "a silence must halve the pool");
        assert_eq!(budget.probe_report().ceiling, 8, "and the ceiling with it");

        // Sixteen workers see the same dead socket at once. Only the first one
        // may count, or the pool lands on one connection for a host that merely
        // hiccuped.
        for _ in 0..8 {
            budget.on_silence();
        }
        assert_eq!(budget.limit(), 8);
    }

    /// Bytes arriving is the only proof that a silence is over, and the pool has
    /// to act on it: a halved ceiling that outlives the outage cost 6.1 s on a
    /// 32 MB file whose host came back after twenty seconds (30.1 s against
    /// 24.0 s once the ceiling was allowed back up).
    #[tokio::test]
    async fn bytes_arriving_put_the_ceiling_back() {
        let (budget, held) = saturated(16).await;
        budget.on_silence();
        assert_eq!(budget.limit(), 8);

        // Still inside the cooldown: a host that accepts a connection and says
        // nothing must not be handed the old pool back.
        budget.note_bytes(4096);
        assert_eq!(budget.limit(), 8, "the cooldown has not run out yet");
        assert_eq!(budget.probe_report().ceiling, 8);

        tokio::time::sleep(SILENCE_COOLDOWN + Duration::from_millis(50)).await;
        budget.note_bytes(4096);
        assert_eq!(
            budget.probe_report().ceiling,
            16,
            "the ceiling must come back"
        );
        assert_eq!(budget.limit(), 16, "and the pool with it, in one step");

        // Doubling continues until the maximum, then stops there.
        tokio::time::sleep(SILENCE_RECOVER + Duration::from_millis(50)).await;
        budget.note_bytes(4096);
        assert_eq!(budget.probe_report().ceiling, 32);
        drop(held);
    }

    /// One outage, one halving. A silence that lasts longer than a retry cycle
    /// used to halve the pool again for the same dead host — sixteen to eight,
    /// then eight to four — and the transfer paid for its tail at two sockets.
    #[tokio::test]
    async fn a_long_silence_halves_once() {
        let (budget, _held) = saturated(16).await;
        budget.on_silence();
        assert_eq!(budget.limit(), 8);
        for _ in 0..8 {
            tokio::time::sleep(SILENCE_COOLDOWN + Duration::from_millis(20)).await;
            budget.on_silence();
            assert_eq!(budget.limit(), 8, "the same outage must not compound");
        }
        // Bytes prove the outage is over. That also lets the pool climb back, so
        // the thing to assert is that the next silence halves whatever it climbed
        // to, rather than confirming a number the climb can change under us.
        budget.note_bytes(4096);
        let before = budget.limit();
        assert!(before > 8, "bytes must let the pool climb back");
        budget.on_silence();
        assert_eq!(budget.limit(), before / 2, "a new outage halves again");
    }

    /// The signal must survive the first chunk arriving too early. An earlier
    /// version consumed it with a swap, so a host that answered inside the
    /// cooldown was never revisited and the ceiling stayed halved for the rest of
    /// the transfer.
    #[tokio::test]
    async fn an_early_chunk_does_not_eat_the_recovery_signal() {
        let (budget, _held) = saturated(16).await;
        budget.on_silence();
        budget.note_bytes(1024);
        assert_eq!(budget.probe_report().ceiling, 8);
        tokio::time::sleep(SILENCE_COOLDOWN + Duration::from_millis(50)).await;
        budget.note_bytes(1024);
        assert_eq!(
            budget.probe_report().ceiling,
            16,
            "the second chunk must still find the signal armed"
        );
    }

    #[tokio::test]
    async fn a_shrunk_pool_still_admits_work_afterwards() {
        let (budget, held) = saturated(16).await;
        budget.on_silence();
        assert_eq!(budget.limit(), 8);
        // The permits open when the silence landed are left alone on purpose:
        // clamping them down would un-count sockets that are still open, which is
        // how an earlier version kept hammering a host that was refusing it. Once
        // those drains finish, the smaller pool has to admit work again rather
        // than deadlock behind a counter it can never satisfy.
        drop(held);
        let mut permits = Vec::new();
        for _ in 0..8 {
            permits.push(
                tokio::time::timeout(Duration::from_millis(500), budget.acquire())
                    .await
                    .expect("every slot of the shrunk pool must be usable"),
            );
        }
        assert_eq!(budget.in_flight(), 8);
        assert!(
            tokio::time::timeout(Duration::from_millis(150), budget.acquire())
                .await
                .is_err(),
            "the ninth worker must wait for the shrunk pool"
        );
    }

    #[tokio::test]
    async fn a_seeded_shared_host_starts_at_the_learned_pool() {
        let budget = Arc::new(HostBudget::with_limits(16, 64));
        budget.seed(ProfileKind::Shared, 4);

        assert_eq!(budget.limit(), 4, "the seed did not take effect");
        let report = budget.probe_report();
        assert_eq!(report.ceiling, 4);
        assert_eq!(report.phase, "baseline");
        assert_eq!(report.probes, 0);
    }

    /// The seed is a head start, not a permanent ceiling: after `SEED_HOLD` growth
    /// gets its room back, because a CDN that metered per address last week may
    /// not this week.
    #[tokio::test]
    async fn a_seeded_pool_is_released_when_it_stops_being_useful() {
        let budget = Arc::new(HostBudget::with_limits(16, 64));
        budget.seed(ProfileKind::Shared, 4);
        let t0 = Instant::now();
        budget.probe_step(t0);

        // Just inside the hold: still capped.
        budget.probe_step(t0 + SEED_HOLD - Duration::from_secs(1));
        assert_eq!(budget.probe_report().ceiling, 4);

        budget.probe_step(t0 + SEED_HOLD + Duration::from_secs(1));
        assert_eq!(
            budget.probe_report().ceiling,
            64,
            "a stale seed kept the pool pinned"
        );
    }

    /// A host proven to meter per connection must not spend the run asking again.
    #[tokio::test]
    async fn a_seeded_per_connection_host_is_not_probed() {
        let (budget, _held) = saturated(16).await;
        budget.seed(ProfileKind::PerConnection, 64);
        let t0 = Instant::now();
        budget.probe_step(t0);
        budget.note_task(4096 * MIB as i64);

        let mut t = t0;
        for _ in 0..12 {
            t += SAMPLE_EVERY;
            budget.note_bytes(2 * MIB);
            budget.probe_step(t);
        }
        assert_eq!(
            budget.yield_cap(),
            0,
            "a known per-connection host was probed"
        );
        assert_eq!(budget.limit(), 16);
        assert_eq!(budget.probe_report().phase, "trusted");
    }

    /// The verdict is what gets stored, so it has to be the current one.
    #[tokio::test]
    async fn the_stored_verdict_follows_the_last_decision() {
        let (budget, _held) = saturated(16).await;
        assert!(budget.profile().is_none(), "a fresh host has no verdict");

        let t0 = Instant::now();
        budget.probe_step(t0);
        budget.note_task(4096 * MIB as i64);
        let mut t = t0;
        for _ in 0..5 {
            t += SAMPLE_EVERY;
            budget.note_bytes(2 * MIB);
            budget.probe_step(t);
        }
        // Still only an engage: no verdict yet.
        assert!(budget.profile().is_none());

        t += PROBE_WINDOW;
        budget.note_bytes(14 * MIB);
        budget.probe_step(t);
        assert_eq!(budget.profile(), Some((ProfileKind::Shared, 8)));

        // The host turns around and starts starving the small pool.
        let t = budget.probe_report().probes;
        assert_eq!(t, 1);
        let (budget2, _held2) = saturated(16).await;
        let t0 = Instant::now();
        budget2.probe_step(t0);
        budget2.note_task(4096 * MIB as i64);
        let mut t = t0;
        for _ in 0..5 {
            t += SAMPLE_EVERY;
            budget2.note_bytes(2 * MIB);
            budget2.probe_step(t);
        }
        t += PROBE_WINDOW;
        budget2.note_bytes(MIB / 2);
        budget2.probe_step(t);
        assert_eq!(
            budget2.profile(),
            Some((ProfileKind::PerConnection, 64)),
            "a revert was not recorded as a per-connection verdict"
        );
    }

    /// The inspector has to be able to say what the probe did, not just what the
    /// pool ended up at: a keep and a revert both just look like "the download got
    /// slower for a second".
    #[tokio::test]
    async fn a_report_names_the_last_few_decisions() {
        let (budget, _held) = saturated(16).await;
        let t0 = Instant::now();
        budget.probe_step(t0);
        budget.note_task(4096 * MIB as i64);

        let mut t = t0;
        for _ in 0..5 {
            t += SAMPLE_EVERY;
            budget.note_bytes(2 * MIB);
            budget.probe_step(t);
        }
        assert_eq!(budget.probe_report().phase, "probing");

        t += PROBE_WINDOW;
        budget.note_bytes(14 * MIB);
        budget.probe_step(t);

        let report = budget.probe_report();
        assert_eq!(report.phase, "baseline");
        assert_eq!(report.probes, 1);
        assert_eq!(report.yield_cap, 8);
        assert_eq!(report.ceiling, 8);
        assert_eq!(report.max, 64);
        assert!(report.bw_bps > 0, "the report has no rate to show");
        let kinds: Vec<&str> = report.history.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, ["engage", "keep"]);
        let keep = report.history.last().unwrap();
        assert_eq!((keep.from, keep.to), (16, 8));

        // A revert is a different verdict on the same event and must look like it.
        let (budget, _held) = saturated(16).await;
        let t0 = Instant::now();
        budget.probe_step(t0);
        budget.note_task(4096 * MIB as i64);
        let mut t = t0;
        for _ in 0..5 {
            t += SAMPLE_EVERY;
            budget.note_bytes(2 * MIB);
            budget.probe_step(t);
        }
        t += PROBE_WINDOW;
        budget.note_bytes(MIB / 2);
        budget.probe_step(t);

        let report = budget.probe_report();
        assert_eq!(report.phase, "trusted");
        let kinds: Vec<&str> = report.history.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, ["engage", "revert"]);
        let revert = report.history.last().unwrap();
        assert_eq!((revert.from, revert.to), (8, 16));
        assert_eq!(report.yield_cap, 0);
        assert_eq!(report.ceiling, 64, "a revert left a ceiling behind");
    }

    /// A reset outranks the probe: the host has spoken, stop guessing.
    #[tokio::test]
    async fn a_reset_cancels_an_active_probe() {
        let (budget, _held) = saturated(16).await;
        let t0 = Instant::now();
        budget.probe_step(t0);
        budget.note_task(4096 * MIB as i64);

        let mut t = t0;
        for _ in 0..5 {
            t += SAMPLE_EVERY;
            budget.note_bytes(8 * MIB / 4);
            budget.probe_step(t);
        }
        assert_eq!(budget.yield_cap(), 8);

        budget.on_rejection();
        assert_eq!(budget.yield_cap(), 0, "the probe survived a refusal");
        assert!(!budget.should_yield(16));
    }

    #[tokio::test]
    async fn a_queued_worker_has_first_claim_on_a_free_connection() {
        let budget = std::sync::Arc::new(HostBudget::with_limits(2, 2));
        assert!(budget.has_room());
        let first = budget.acquire().await;
        assert!(budget.has_room(), "one of two in use");
        let _second = budget.acquire().await;
        assert!(!budget.has_room(), "both in use");
        let waiting = tokio::spawn({
            let budget = budget.clone();
            async move { budget.acquire().await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(first);
        assert!(!budget.has_room(), "free, but somebody is in line for it");
        let served = waiting.await.unwrap();
        drop(served);
        assert!(budget.has_room());
    }
}
