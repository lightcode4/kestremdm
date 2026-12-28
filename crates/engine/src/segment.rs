use crate::mirrors::MirrorHealth;
use crate::models::{SegmentState, UrlProbeResult};
use crate::stream::is_stream_url;
use crate::throttle::BandwidthLimiter;
use futures_util::StreamExt;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION,
    CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE,
};
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use tokio::fs::OpenOptions;
use tokio::io::{AsyncSeekExt, SeekFrom};
use tokio::sync::RwLock;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use url::Url;

const MIN_SEGMENT_SIZE: u64 = 512 * 1024; // 512 KiB minimum per segment
/// Smallest tail worth handing to a second connection. This is deliberately
/// smaller than `MIN_SEGMENT_SIZE`: a congested connection is often left holding
/// a few hundred kilobytes at the end, and at that point a 1 MiB floor would force
/// it to crawl the remaining bytes alone. Splitting has to stay available while it
/// still buys something.
const MIN_STEAL_CHUNK: u64 = 128 * 1024; // 128 KiB per side
const MIN_STEAL_REMAINING: u64 = MIN_STEAL_CHUNK * 2; // 256 KiB before splitting
/// How much one connection gathers before it goes to disk.
///
/// The socket hands over 16-400 KiB at a time, and each piece used to cost a
/// thread hop for the write, a hash call on the network thread and two locks
/// shared by every worker. One hop per MiB does the same work.
const FLUSH_BYTES: usize = 1024 * 1024;
/// A slow connection does not wait for a full block: progress on screen, and what
/// a crash can lose, are both bounded by this.
const FLUSH_EVERY: std::time::Duration = std::time::Duration::from_millis(250);
/// A connection that will need this much longer to finish alone gets help from an
/// idle worker. Below it, the new request costs about what it saves.
const HELP_IF_LEFT_SECS: f64 = 1.0;
/// How long a segment must stay behind before it counts as congested.
const SLOW_MS_BEFORE_STEAL: u32 = 1000;
const MAX_TOTAL_SEGMENTS: usize = 64;
pub const MAX_RETRIES: u32 = 5;

/// How many times one segment may be turned away by the host's connection ceiling
/// before it starts spending real retries. These are not route failures — the
/// budget provoked them and is shrinking in response — so they get their own
/// allowance and a short wait instead of the exponential backoff.
const CONGESTION_RETRIES: u32 = 12;

/// How many silence rounds one transfer may spend before giving up.
///
/// Sized against a measurement, not a feeling: `proof.ovh.net` ignored the address
/// for about five minutes after a burst, so patience has to be longer than that or
/// a recoverable host is abandoned. Twelve rounds of a 90 s cap come to roughly
/// five and a half minutes including detection — long enough to outlast that
/// penalty, short enough that a dead host produces an error instead of a bar that
/// never moves.
const SILENCE_RETRIES: u32 = 12;

/// How many times one worker may abandon its current URL for a faster one.
///
/// Two is enough to fix a bad initial assignment, and bounded so a table of
/// mirrors that keeps changing its mind cannot turn into a download that moves
/// house five times and finishes last.
const MAX_REROUTES: u32 = 2;

/// Marks an attempt that was turned away by the host's ceiling. It travels as an
/// error because that is how the attempt unwinds, but the worker treats it as
/// "not finished, not a failure": the connection slot is released and the segment
/// comes back for another one under the limit the refusal just produced. Retrying
/// while still holding the slot is what hammered the origin — measured at 292
/// refusals in twenty seconds at a ceiling of sixteen.
const CONGESTION_MARK: &str = "\u{1}congestion";

/// Returned when a throughput probe asked this worker to leave its segment. The
/// segment stays incomplete and the worker rejoins the queue: the point of the
/// probe is fewer sockets, not fewer bytes, so the work has to survive it.
const YIELD_MARK: &str = "\u{1}yield";

/// Returned when the URL this worker is reading from has been measured at half
/// the rate of a live peer. Like `YIELD_MARK`, the bytes already written stay
/// written: the point is to move the socket, not to lose the work.
const REROUTE_MARK: &str = "\u{1}reroute";

/// The host accepted the request and then sent nothing. Distinct from a reset:
/// a reset is the host saying "too many", silence is it saying nothing at all.
/// Measured on `proof.ovh.net`, where sixteen sockets ran at 12.2 MiB/s and were
/// then ignored — without this the worker waits on a socket forever and the
/// download reports "active" until the user gives up.
const SILENCE_MARK: &str = "\u{1}silence";

/// How many silences one transfer counts as separate events. Sixteen sockets go
/// quiet at the same instant, so a per-worker allowance multiplies the patience
/// by the pool size — measured at over seven minutes of "still downloading" on a
/// host that had already gone.
///
/// How long round `n` holds the transfer before the next silence counts as a new
/// event. Doubling from 600 ms, capped at 45 s: twelve rounds come to about six
/// minutes of patience, which is the penalty measured on `proof.ovh.net`.
fn wait_for(round: u32) -> std::time::Duration {
    std::time::Duration::from_millis(600u64.saturating_mul(1 << (round - 1).min(6)).min(45_000))
}

/// One transfer's view of "the host has stopped answering".
///
/// `Instant` rather than a clock, because the question is how long this process
/// has been waiting, not what time it is.
#[derive(Default)]
pub struct SilenceWatch {
    rounds: std::sync::atomic::AtomicU32,
    next_at: std::sync::Mutex<Option<std::time::Instant>>,
    /// Workers that hold a segment. When none is left there is nobody to help, also
    /// when the last one gave up and its segment will never complete.
    busy: std::sync::atomic::AtomicUsize,
    /// Woken when a worker puts its segment down, so one that is waiting to help
    /// leaves with the last byte instead of on its next look around.
    put_down: tokio::sync::Notify,
}

/// Held by a worker for as long as it has a segment. Released on every way out,
/// a panic included: whoever waits to help must never wait for a worker that is gone.
struct Busy(Arc<SilenceWatch>);

impl Busy {
    fn new(watch: &Arc<SilenceWatch>) -> Self {
        watch.busy.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(watch.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.0.put_down.notify_waiters();
    }
}

impl SilenceWatch {
    /// Count a silence, at most once per round.
    ///
    /// The sixteen workers that notice the same outage must count as one event,
    /// otherwise the pool would burn its whole allowance in the first second and
    /// give up while the host was still inside a routine punishment window.
    fn note(&self) -> u32 {
        let now = std::time::Instant::now();
        let mut next = self.next_at.lock().unwrap();
        if let Some(t) = *next {
            // A round is not over until its wait is. Sixteen workers notice the
            // same outage within a few seconds of each other; counting each of
            // them as a new round burned the whole allowance in 160 s, which is
            // shorter than the penalty it is meant to outlast.
            if now < t {
                return self
                    .rounds
                    .load(std::sync::atomic::Ordering::Relaxed)
                    .max(1);
            }
        }
        let round = self
            .rounds
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        *next = Some(now + wait_for(round));
        round
    }

    /// A byte arrived, so the outage is over: forget the rounds.
    ///
    /// Without this the backoff keeps growing past the outage it was waiting out.
    /// Measured on a host that went quiet at 8 MB of a 32 MB file and came back
    /// after ten seconds: the round counter had reached the four-second sleeps by
    /// then, so the pool sat idle for another four seconds after service had
    /// resumed and the transfer finished 4.2 s behind aria2 (15.4 s against
    /// 11.2 s). Bytes arriving is proof the punishment is over; waiting out a
    /// sleep that was sized for a dying host is not patience, it is idleness.
    pub fn answered(&self) {
        if self.rounds.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            self.rounds.store(0, std::sync::atomic::Ordering::Relaxed);
            *self.next_at.lock().unwrap() = None;
        }
    }
}

/// How long a body may deliver nothing before the connection is written off.
/// Generous on purpose: a slow-but-alive route sends a chunk every few hundred
/// milliseconds even at 64 KiB/s, so eight seconds of nothing is a stall, not
/// latency.
const IDLE_READ: std::time::Duration = std::time::Duration::from_secs(8);

/// How long the response headers may take. Shorter than the body window because
/// a server that has not answered at all by now is not about to.
const HEADER_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The probe before a transfer is one request, so its deadline is shorter than a
/// segment's: a HEAD that has not answered in twelve seconds is not about to.
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(12);

/// A HEAD is cheaper to write off than a range request that carries the answer:
/// six seconds of nothing is already a dead handshake, not latency.
const PROBE_HEAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);

/// Attempts at that probe, with a doubling wait between them.
///
/// A host inside a punishment window answers nothing for minutes, and the probe
/// runs before any segment exists — so without retries the transfer died at
/// "Network probe failed" on exactly the host shape the segment loop now handles,
/// which is how a 19%-complete file became a fresh download. Three attempts is
/// deliberately less patience than the transfer gets: a first byte that never
/// arrives is better spent starting late than waited for forever. Eleven seconds
/// of waiting in total, plus at most eighteen seconds of asking.
const PROBE_ATTEMPTS: u32 = 3;

/// Backoff per retry attempt, in milliseconds.
///
/// A connection that is reset while the request is still being written has not
/// cost anything yet — no bytes were copied, no file offset moved, and the origin
/// never saw the request. Waiting 600 ms for that is pure loss: with sixteen
/// segments all opening sockets at once, a handful get reset by a listen backlog,
/// and a fixed 600 ms turns one transient RST into a visible tail on the transfer.
/// The first retry is therefore immediate, and later ones back off as before so a
/// genuinely broken route is not hammered.
fn retry_delay_ms(retries: u32) -> u64 {
    match retries {
        0 | 1 => 0,
        2 => 250,
        3 => 600,
        4 => 1200,
        _ => 2000,
    }
}

/// Per-worker timeline, off unless `KDM_TRACE_SEGMENTS` is set.
///
/// End-to-end wall clock says a download was slow; it does not say whether every
/// worker was slow or one worker finished two seconds after the rest. That
/// distinction decides where to look, and it cannot be recovered after the fact,
/// so each worker prints when it starts, when it gets a connection slot, and when
/// it finishes. Timestamps are relative to the first worker, in milliseconds.
pub fn seg_trace(what: impl FnOnce() -> String) {
    use std::sync::OnceLock;
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    if std::env::var_os("KDM_TRACE_SEGMENTS").is_none() {
        return;
    }
    let start = *START.get_or_init(std::time::Instant::now);
    eprintln!("[seg] {:>8.1} {}", start.elapsed().as_secs_f64() * 1000.0, what());
}

/// Split `total_bytes` into balanced byte ranges for parallel downloading.
pub fn plan_segments(total_bytes: u64, requested_segments: usize) -> Vec<SegmentState> {
    if total_bytes == 0 {
        return vec![SegmentState {
            index: 0,
            start_byte: 0,
            end_byte: 0,
            downloaded_bytes: 0,
            speed_bps: 0,
            completed: true,
            retries: 0,
            stolen: false,
            ..Default::default()
        }];
    }

    let max_by_size = (total_bytes / MIN_SEGMENT_SIZE).max(1) as usize;
    let count = requested_segments.clamp(1, 32).min(max_by_size);
    let base_chunk = total_bytes / count as u64;
    let mut segments = Vec::with_capacity(count);

    for i in 0..count {
        let start = i as u64 * base_chunk;
        let end = if i == count - 1 {
            total_bytes - 1
        } else {
            (i as u64 + 1) * base_chunk - 1
        };
        segments.push(SegmentState {
            index: i,
            start_byte: start,
            end_byte: end,
            downloaded_bytes: 0,
            speed_bps: 0,
            completed: false,
            retries: 0,
            stolen: false,
            ..Default::default()
        });
    }

    segments
}

/// Dynamic work-stealing: split the remaining bytes of the segment that will
/// finish last, and append a `stolen: true` segment for the idle worker.
///
/// Splitting is not free: the victim abandons the bytes already in flight, and the
/// new connection has to be opened. Splitting every large segment turned a clean
/// 16-way download into half-finished fragments and wasted ~7% of a transfer that
/// was about to end anyway. So a segment is split for one of two reasons:
///
/// * it has been under half the speed of the fastest one for a full second, or
/// * at its own speed it still needs more than `HELP_IF_LEFT_SECS`.
///
/// The second is what big files need. Sixteen healthy connections are never equally
/// fast, and on a 4 GiB file at 9-16 MiB/s each the quick ones used to finish, find
/// nobody "slow", and leave: 28.0 s where every connection busy to the end takes 20.
///
/// `thief_bps` is what the idle worker's last segment ran at. The cut is placed so
/// both sides end together, which takes one split where halving takes several.
///
/// At startup every speed is zero, and that is not evidence of anything.
pub fn try_steal_segment(segments: &mut Vec<SegmentState>, thief_bps: u64) -> Option<usize> {
    if segments.len() >= MAX_TOTAL_SEGMENTS {
        return None;
    }

    let fastest = segments.iter().map(|s| s.speed_bps).max().unwrap_or(0);

    let victim_idx = segments
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            if s.completed || unclaimed(s) < MIN_STEAL_REMAINING {
                return false;
            }
            // Jitter alone must not trigger a split: a healthy link swings by 3x
            // between windows, but it does not stay behind for a full second.
            let behind = fastest > 0
                && s.speed_bps.saturating_mul(2) < fastest
                && s.slow_ms >= SLOW_MS_BEFORE_STEAL;
            behind || (s.speed_bps > 0 && secs_left(s) > HELP_IF_LEFT_SECS)
        })
        .max_by(|(_, a), (_, b)| secs_left(a).total_cmp(&secs_left(b)))
        .map(|(idx, _)| idx)?;

    let victim = &mut segments[victim_idx];
    let remaining = unclaimed(victim);
    let victim_share = if thief_bps == 0 {
        0.5
    } else {
        victim.speed_bps as f64 / (victim.speed_bps as f64 + thief_bps as f64)
    };
    let keep = ((remaining as f64 * victim_share) as u64)
        .clamp(MIN_STEAL_CHUNK, remaining - MIN_STEAL_CHUNK);
    let stolen_end = victim.end_byte;
    let stolen_start = stolen_end + 1 - (remaining - keep);
    victim.end_byte = stolen_start - 1;

    let new_index = segments.len();
    segments.push(SegmentState {
        index: new_index,
        start_byte: stolen_start,
        end_byte: stolen_end,
        stolen: true,
        ..Default::default()
    });

    Some(new_index)
}

/// Bytes of a segment that are neither on disk nor being written right now.
fn unclaimed(s: &SegmentState) -> u64 {
    s.total_bytes()
        .saturating_sub(s.downloaded_bytes.max(s.claimed_bytes))
}

fn secs_left(s: &SegmentState) -> f64 {
    unclaimed(s) as f64 / s.speed_bps.max(1) as f64
}

/// Could a segment that cannot be split now become worth splitting later? True
/// while one is still connecting, retrying or waiting for a slot, because its speed
/// is unknown, and while the host has no `room` for the connection a helper needs.
/// A worker that leaves now is a connection the end of the file does not have.
fn may_need_help(segments: &[SegmentState], room: bool) -> bool {
    segments.len() < MAX_TOTAL_SEGMENTS
        && segments.iter().any(|s| {
            !s.completed && (s.speed_bps == 0 || !room) && unclaimed(s) >= MIN_STEAL_REMAINING
        })
}

pub fn build_header_map(headers: &HashMap<String, String>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        if let (Ok(name), Ok(val)) = (HeaderName::from_str(k), HeaderValue::from_str(v)) {
            map.insert(name, val);
        }
    }
    map
}

/// Probe a URL using HEAD (falling back to a 0-0 Range GET) to discover size, filename, and resumability.
/// Ask the host what it is holding, without letting it hold the process.
///
/// Every failure here is a *start* failure: there is no segment and no offset to
/// fall back on, so the only lever is whether to ask again. A quiet host is asked
/// four times, one, two and four seconds apart, and then the download is reported
/// as unreachable instead of waiting on a socket that may never speak.
async fn probe_with_retries(
    client: &Client,
    raw_url: &str,
    hmap: &HeaderMap,
) -> Result<reqwest::Response, String> {
    let mut last = String::from("no attempt was made");
    for attempt in 0..PROBE_ATTEMPTS {
        if attempt > 0 {
            let wait = std::time::Duration::from_secs(1 << (attempt - 1));
            tokio::time::sleep(wait).await;
        }
        let head = tokio::time::timeout(
            PROBE_HEAD_TIMEOUT,
            client.head(raw_url).headers(hmap.clone()).send(),
        )
        .await;
        // Whatever HEAD says, the ranged GET below gets the last word: it is the
        // request that carries the size and the range support, and an origin that
        // refuses HEAD is not an origin that refuses the file.
        if let Ok(Ok(r)) = head {
            if r.status().is_success() {
                return Ok(r);
            }
        }
        let ranged = tokio::time::timeout(
            PROBE_TIMEOUT,
            client
                .get(raw_url)
                .headers(hmap.clone())
                .header(RANGE, "bytes=0-0")
                .send(),
        )
        .await;
        match ranged {
            Ok(Ok(r)) => return Ok(r),
            // A connection that is refused, reset, or cannot be resolved is an
            // answer, and a fast one. Retrying it buys nothing and costs a
            // download: a dead primary URL behind a working mirror spent three
            // seconds on sleeps between attempts it was never going to pass, and
            // the mirror row went from 1.93 s to 4.96 s because of it. Only
            // silence is worth asking about twice.
            Ok(Err(e)) if e.is_connect() => {
                return Err(format!("Network probe failed: {e}"));
            }
            Ok(Err(e)) => last = format!("Network probe failed: {e}"),
            Err(_) => {
                last = format!(
                    "Network probe failed: no answer in {}s",
                    PROBE_TIMEOUT.as_secs()
                )
            }
        }
    }
    Err(last)
}

/// The total size out of `Content-Range: bytes 0-0/1048576`, or `bytes */1234`.
/// The range part is deliberately ignored: this is only ever asked for the
/// number after the slash.
fn parse_content_range_total(value: &str) -> Option<u64> {
    let (_, total) = value.rsplit_once('/')?;
    let total = total.trim();
    if total == "*" {
        return None;
    }
    total.parse::<u64>().ok()
}

pub async fn probe_url(client: &Client,
    raw_url: &str,
    extra_headers: &HashMap<String, String>,
) -> Result<UrlProbeResult, String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid URL: {e}"))?;
    let host = parsed.host_str().unwrap_or("unknown").to_string();
    let is_stream = is_stream_url(raw_url);
    let mut hmap = build_header_map(extra_headers);
    // Ask for the raw bytes so Content-Length is the on-disk size, not a compressed size.
    hmap.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));

    let resp = probe_with_retries(client, raw_url, &hmap).await?;

    let headers = resp.headers();
    // Content-Range first, Content-Length second. When the probe fell back to a
    // ranged GET, Content-Length describes the range it asked for ("bytes=0-0"),
    // not the file: reading it as the size made an origin that refuses HEAD hand
    // back "1 byte". The engine then finished a 256 MiB transfer as a 1-byte file
    // and printed Done. Only Content-Range carries the total in that response.
    // A size of zero is never a file worth downloading either, so it counts as
    // unknown rather than as an empty file.
    let total_bytes = headers
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range_total)
        .or_else(|| {
            headers
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
        })
        .filter(|n| *n > 0);

    let accept_ranges = headers
        .get(ACCEPT_RANGES)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.eq_ignore_ascii_case("bytes"))
        .unwrap_or(false);

    let resumable = accept_ranges || resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    let protocol = Some(if resp.version() == reqwest::Version::HTTP_2 {
        "h2".to_string()
    } else {
        "http/1.1".to_string()
    });

    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let filename = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_disposition_filename)
        .or_else(|| {
            parsed
                .path_segments()
                .and_then(|segs| segs.filter(|s| !s.is_empty()).next_back())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "download.bin".to_string());
    let filename = sanitize_filename(&filename);

    Ok(UrlProbeResult {
        url: raw_url.to_string(),
        filename,
        host,
        total_bytes,
        resumable,
        content_type,
        protocol,
        is_stream,
    })
}

/// Reduce an untrusted filename (from `Content-Disposition`, the URL path, or the browser bridge)
/// to a single safe path component so it can never escape the destination directory.
pub fn sanitize_filename(raw: &str) -> String {
    const FALLBACK: &str = "download.bin";
    // Keep only the final component, treating both `/` and `\` as separators.
    let last = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = last
        .chars()
        .map(|c| match c {
            c if c.is_control() => '_',
            ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    // Strip leading dots/whitespace (blocks `.`, `..`, hidden dotfiles) and trailing dots/spaces
    // (Windows silently drops them).
    let trimmed = cleaned
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        return FALLBACK.to_string();
    }
    // Cap length at 255 bytes on a char boundary.
    let mut end = trimmed.len().min(255);
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_string()
}

fn parse_content_disposition_filename(header: &str) -> Option<String> {
    for part in header.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = trimmed.strip_prefix("filename=") {
            let clean = rest.trim_matches('"').trim_matches('\'');
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// Attempt to auto-discover an official SHA-256 checksum sidecar (`<url>.sha256`) with a fast timeout.
pub async fn probe_auto_sha256(client: &Client, raw_url: &str) -> Option<String> {
    // A ".sha256" sidecar is a few dozen bytes. Some servers answer every unknown
    // path with 200 and the whole file, so this must never read the body to the
    // end: without a cap, a lenient server turns a courtesy lookup into a stalled
    // startup. Read at most a few hundred bytes and give up fast.
    const MAX_SIDECAR_BYTES: usize = 1024;
    const BUDGET: std::time::Duration = std::time::Duration::from_millis(1200);

    let sha_url = format!("{raw_url}.sha256");
    let fetch = async {
        let resp = client.get(&sha_url).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        // A real sidecar never announces a large body; refuse one outright.
        if resp
            .content_length()
            .is_some_and(|n| n as usize > MAX_SIDECAR_BYTES)
        {
            return None;
        }
        let mut body = Vec::with_capacity(128);
        let mut stream = resp.bytes_stream();
        use futures_util::StreamExt;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.ok()?;
            body.extend_from_slice(&chunk);
            if body.len() >= MAX_SIDECAR_BYTES {
                break;
            }
        }
        parse_sha256_token(&String::from_utf8_lossy(&body))
    };

    tokio::time::timeout(BUDGET, fetch).await.ok().flatten()
}

pub fn parse_sha256_token(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let clean = token.trim();
        if clean.len() == 64 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(clean.to_lowercase());
        }
    }
    None
}

/// Worker loop: downloads its initial segment, then dynamically steals work from
/// the slowest remaining segment until all ranges are complete.
///
/// When the file is reachable from several URLs the segment is not pinned to one
/// of them: a failure rotates to the next healthy URL and only fails the worker
/// once every URL has been tried at least once. See [`crate::mirrors`].
pub async fn run_segment_worker(
    client: Client,
    pool: Option<Arc<crate::connpool::ConnPool>>,
    urls: Vec<String>,
    health: Arc<MirrorHealth>,
    budget: Arc<crate::hostbudget::HostBudget>,
    dest_path: &Path,
    initial_index: usize,
    segments_state: Arc<RwLock<Vec<SegmentState>>>,
    extra_headers: HeaderMap,
    limiter: BandwidthLimiter,
    cancel: CancellationToken,
    silence: Arc<SilenceWatch>,
    use_range: bool,
    retry_budget: u32,
) -> Result<(), String> {
    // Two cursors, and keeping them apart matters: the segment this worker is
    // responsible for only changes when it steals, while the URL only changes
    // when one fails. Conflating them once downloaded the wrong byte range.
    let mut seg_index = initial_index;
    let mut url_cursor = initial_index;
    let url_count = urls.len().max(1);
    // How many distinct URLs this segment has already been given to. Only counts
    // a URL once, so a two-mirror file tries both and then gives up rather than
    // cycling until the retry budget runs out.
    let mut urls_tried: u32 = 0;
    let mut congestions: u32 = 0;
    let mut reroutes: u32 = 0;
    let mut running: Option<RunningHash> = None;
    let mut busy = Some(Busy::new(&silence));

    seg_trace(|| format!("worker {initial_index} up"));

    loop {
        let url_index = health.pick(url_cursor % url_count);
        let url = urls[url_index % url_count].clone();
        // On HTTP/2 a worker asks for a stream slot rather than assuming it owns a
        // socket; the pool decides which connection carries it. Releasing the slot
        // when the segment is done is what lets a waiting worker start early
        // instead of at the next ramp step.
        // The socket index matters when a request fails: over HTTP/2 a refused
        // handshake is a property of that socket, and the pool has to hear about it
        // or it will keep offering it.
        let (socket, worker_client, slot) = match pool.as_ref() {
            Some(p) => {
                let (idx, c, permit) = p.acquire().await;
                (Some(idx), c, Some(permit))
            }
            None => (None, client.clone(), None),
        };
        // One connection slot for the whole attempt, released when the segment is
        // done or the attempt fails. Waiting here is the engine's demand signal:
        // if four tasks want more sockets than the host allows, the budget grows
        // until a reset tells it to stop.
        let wanted_at = std::time::Instant::now();
        let permit = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            p = budget.acquire() => p,
        };
        let rank = permit.rank;
        let waited_ms = wanted_at.elapsed().as_millis() as u64;
        if waited_ms >= 5 {
            seg_trace(|| format!("worker {seg_index} waited {waited_ms} ms for a slot (rank {rank})"));
        }
        let result = download_segment(
            worker_client,
            url,
            dest_path,
            seg_index,
            segments_state.clone(),
            extra_headers.clone(),
            limiter.clone(),
            cancel.clone(),
            use_range,
            retry_budget,
            budget.clone(),
            pool.as_ref().zip(socket).map(|(p, i)| (p.clone(), i)),
            rank,
            silence.clone(),
            health.clone(),
            url_index,
            reroutes < MAX_REROUTES,
            &mut running,
        )
        .await;
        drop(permit);
        drop(slot);

        match result {
            // No reset of urls_tried here: the only place the loop can go next is
            // the steal branch below, which resets it when it takes new work.
            Ok(()) => {
                drop(busy.take());
                {
                    let guard = segments_state.read().await;
                    let seg = &guard[seg_index];
                    seg_trace(|| {
                        format!(
                            "segment {seg_index} done, {} of {} bytes",
                            seg.downloaded_bytes,
                            seg.end_byte.saturating_sub(seg.start_byte) + 1
                        )
                    });
                }
                if let (Some(p), Some(idx)) = (pool.as_ref(), socket) {
                    p.unpark(idx);
                }
                health.record_success(url_index);
            }
            Err(e) => {
                // An HTTP status is the server answering, so the socket is fine.
                // Anything else may be that socket being closed, and over h2 the
                // pool keeps it unless it is told.
                if let (Some(p), Some(idx)) = (pool.as_ref(), socket) {
                    if !e.starts_with("HTTP") {
                        p.park(idx);
                    }
                }
                // Turned away by the ceiling, not by this URL: release the slot,
                // hold off for a moment, and come back to the same URL under the
                // limit the refusal produced.
                if e.starts_with(YIELD_MARK) {
                    // Another worker keeps its socket; this one waits for a slot.
                    // The bytes written so far are recorded, so the segment
                    // continues from where it stopped instead of restarting.
                    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                    continue;
                }
                if e.starts_with(REROUTE_MARK) {
                    // A peer was measured at twice this URL's rate. The bytes are
                    // on disk and hashed, so this resumes on the other host at the
                    // same offset; the cursor moves so `pick` is free to choose it.
                    reroutes += 1;
                    url_cursor = url_cursor.wrapping_add(1);
                    continue;
                }
                if e.starts_with(SILENCE_MARK) {
                    if cancel.is_cancelled() {
                        return Ok(());
                    }
                    // The host went quiet on this socket. The budget has already
                    // shrunk the ceiling; wait out one cooldown and try again, so
                    // the retry does not immediately re-open the pool that caused
                    // it. Its own allowance, because a host that never comes back
                    // must end the download rather than loop.
                    let round = silence.note();
                    if round > SILENCE_RETRIES {
                        return Err(format!(
                            "Segment {seg_index}: host stopped answering and did not recover"
                        ));
                    }
                    if let (Some(p), Some(idx)) = (pool.as_ref(), socket) {
                        p.park(idx);
                    }
                    // Back off exponentially. A silence is a window, not a
                    // packet-loss event: `proof.ovh.net` ignored the address for
                    // about five minutes. Eight attempts with a doubling wait and
                    // an eight-second detection each is roughly three minutes of
                    // patience, which is the difference between a transfer that
                    // resumes and one that has to be started again by hand. The
                    // cap is 90 s so the last rounds still sit inside that window.
                    tokio::time::sleep(wait_for(round)).await;
                    continue;
                }
                if e.starts_with(CONGESTION_MARK) {
                    if cancel.is_cancelled() {
                        return Ok(());
                    }
                    // The allowance lives here, not in the single attempt, because
                    // each attempt starts its count from zero and a host that never
                    // stops refusing would spin forever.
                    congestions += 1;
                    if congestions > CONGESTION_RETRIES {
                        return Err(format!("Segment {seg_index} refused by host repeatedly"));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                    continue;
                }
                health.record_failure(url_index);
                urls_tried += 1;
                if cancel.is_cancelled() {
                    return Ok(());
                }
                // Every URL has had a turn: this is not one bad mirror, it is the
                // file. Report the error rather than looping on a dead host.
                if urls_tried as usize >= url_count {
                    return Err(e);
                }
                url_cursor = url_index + 1;
                continue;
            }
        }

        if cancel.is_cancelled() || !use_range {
            return Ok(());
        }

        // Dynamic work-stealing: take part of the segment that will finish last.
        // Over HTTP/2 that only pays if the thief gets its own connection. Putting
        // the stolen half on a socket already carrying a capped stream just splits
        // that socket's bandwidth in two, so the same bytes arrive at the same time
        // plus a handshake. On a per-connection-metered origin splitting is
        // measurably negative, so it needs a free socket to be worth doing.
        let stolen = loop {
            if pool.as_ref().is_some_and(|p| !p.has_idle_connection()) {
                return Ok(());
            }
            let put_down = silence.put_down.notified();
            tokio::pin!(put_down);
            // Listening starts before the look, or a segment finishing in between
            // is a wake-up nobody hears.
            put_down.as_mut().enable();
            {
                let mut guard = segments_state.write().await;
                // Splitting a segment when the host is at its limit only parks the
                // stolen part behind the connection it was taken from: 10.1 s
                // instead of 8.0 on a server that allows eight.
                let room = budget.has_room();
                if room {
                    let my_bps = guard[seg_index].speed_bps;
                    if let Some(next) = try_steal_segment(&mut guard, my_bps) {
                        busy = Some(Busy::new(&silence));
                        break next;
                    }
                }
                if silence.busy.load(std::sync::atomic::Ordering::SeqCst) == 0
                    || !may_need_help(&guard, room)
                {
                    return Ok(());
                }
            }
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = put_down => {}
                _ = tokio::time::sleep(FLUSH_EVERY) => {}
            }
        };

        seg_index = stolen;
        url_cursor = stolen;
        urls_tried = 0;
    }
}

/// The digest of a segment's bytes so far, kept across attempts.
///
/// A dropped connection, a yield or a reroute continues the same segment in the
/// same worker. Reading the prefix back from disk each time was invisible on a
/// 2 MiB segment and is gigabytes on a 100 GB file.
struct RunningHash {
    seg: usize,
    bytes: u64,
    sha: Sha256,
}

/// Received bytes on their way to disk, with the file and digest they belong to.
struct Block {
    file: std::fs::File,
    sha: Sha256,
    chunks: Vec<bytes::Bytes>,
}

impl Block {
    /// Write and hash the first `len` gathered bytes, off the network threads.
    async fn write(mut self, len: usize) -> Result<Self, String> {
        tokio::task::spawn_blocking(move || {
            use std::io::Write;
            let mut left = len;
            for chunk in self.chunks.drain(..) {
                let part = &chunk[..chunk.len().min(left)];
                self.file.write_all(part)?;
                self.sha.update(part);
                left -= part.len();
            }
            Ok(self)
        })
        .await
        .map_err(|e| format!("Disk writer stopped: {e}"))?
        .map_err(|e: std::io::Error| {
            // A volume that filled up is not a network fault and must not be retried
            // as one: retrying writes the same bytes to the same full disk. Say what
            // happened and stop.
            if e.raw_os_error() == Some(28) || e.raw_os_error() == Some(112) {
                "Not enough disk space: the volume filled while writing".to_string()
            } else {
                format!("Disk write error: {e}")
            }
        })
    }
}

/// Why the receive loop stopped.
enum Stop {
    Finished,
    Dropped,
    Cancelled,
    Silent,
    Yield,
    Reroute,
}

/// Download a single byte-range segment to its exact offset in `dest_path`, honoring dynamic
/// `end_byte` truncation if another worker steals our tail.
async fn download_segment(
    client: Client,
    url: String,
    dest_path: &Path,
    seg_index: usize,
    segments_state: Arc<RwLock<Vec<SegmentState>>>,
    extra_headers: HeaderMap,
    limiter: BandwidthLimiter,
    cancel: CancellationToken,
    use_range: bool,
    retry_budget: u32,
    budget: Arc<crate::hostbudget::HostBudget>,
    socket: Option<(Arc<crate::connpool::ConnPool>, usize)>,
    rank: u32,
    silence: Arc<SilenceWatch>,
    health: Arc<MirrorHealth>,
    url_index: usize,
    may_reroute: bool,
    running: &mut Option<RunningHash>,
) -> Result<(), String> {
    loop {
        if cancel.is_cancelled() {
            return Ok(());
        }

        let (start_byte, mut start_offset, end_byte, mut already_done) = {
            let mut guard = segments_state.write().await;
            let seg = &mut guard[seg_index];
            if seg.completed {
                return Ok(());
            }
            // Without ranges every answer starts at byte zero, so there is nothing
            // to continue. Appending it to what a dropped attempt left behind made
            // a file of the right length with the wrong contents.
            if !use_range {
                restart(seg);
            }
            (
                seg.start_byte,
                seg.start_byte + seg.downloaded_bytes,
                seg.end_byte,
                seg.downloaded_bytes,
            )
        };

        if use_range && start_offset > end_byte {
            let mut guard = segments_state.write().await;
            guard[seg_index].speed_bps = 0;
            guard[seg_index].completed = true;
            return Ok(());
        }

        // The digest has to start from the bytes already written. Usually this worker
        // still holds it; after a restart it comes from disk, and that happens before
        // the request, because a server does not wait while gigabytes are read back.
        let mut sha = match running.take() {
            Some(r) if r.seg == seg_index && r.bytes == already_done => r.sha,
            _ if already_done == 0 => Sha256::new(),
            _ => {
                let expected = {
                    let guard = segments_state.read().await;
                    guard[seg_index]
                        .hash
                        .clone()
                        .filter(|_| guard[seg_index].hash_bytes == already_done)
                };
                match crate::hash::hash_prefix(dest_path, start_byte, already_done).await {
                    Ok(h) if expected.is_none_or(|e| hex::encode(h.clone().finalize()) == e) => h,
                    Ok(_) => {
                        // The bytes we were about to build on are not the ones we
                        // wrote. Drop them and start this segment over.
                        let _ = record_retry(
                            &segments_state,
                            seg_index,
                            "on-disk bytes did not match the recorded hash".into(),
                            retry_budget,
                        )
                        .await;
                        restart(&mut segments_state.write().await[seg_index]);
                        continue;
                    }
                    Err(e) => {
                        // Cannot read what we supposedly wrote: treat it as absent.
                        tracing::warn!("segment {seg_index}: {e}");
                        restart(&mut segments_state.write().await[seg_index]);
                        continue;
                    }
                }
            }
        };

        // Byte offsets only line up with uncompressed bodies, so never negotiate compression.
        let mut req = client
            .get(&url)
            .headers(extra_headers.clone())
            .header(ACCEPT_ENCODING, "identity");
        if use_range {
            req = req.header(RANGE, format!("bytes={start_offset}-{end_byte}"));
        }

        let sent_at = Instant::now();
        let resp_res = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            r = tokio::time::timeout(HEADER_WAIT, req.send()) => match r {
                Ok(inner) => inner,
                Err(_) => {
                    // No answer at all. The pool size is the only thing we can
                    // change, so treat it as a silence and let the caller retry
                    // under a smaller ceiling.
                    budget.on_silence();
                    return Err(format!("{SILENCE_MARK}{seg_index}"));
                }
            },
        };
        let ttfb_ms = sent_at.elapsed().as_millis().min(u32::MAX as u128) as u32;

        let resp = match resp_res {
            Ok(r) if r.status().is_success() => {
                segments_state.write().await[seg_index].ttfb_ms = Some(ttfb_ms);
                r
            }
            Ok(r) => {
                let code = r.status();
                let Some(attempt) = record_retry(
                    &segments_state,
                    seg_index,
                    format!("HTTP {}", code.as_u16()),
                    retry_budget,
                )
                .await
                else {
                    return Err(format!("Segment {seg_index} HTTP error {code}"));
                };
                // An HTTP error means the server answered, so it is a real signal
                // and waiting is the right response even on the first retry.
                let wait = retry_delay_ms(attempt).max(250);
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                continue;
            }
            Err(e) => {
                let why = if e.is_timeout() {
                    "timed out".to_string()
                } else if e.is_connect() {
                    // Refused or unreachable: the host is not there, which says
                    // nothing about how many connections it would tolerate.
                    "could not connect".to_string()
                } else {
                    // The connection was accepted and then reset while the request
                    // was going out. That is the shape of a per-IP ceiling, and the
                    // one signal worth shrinking the budget for.
                    budget.on_rejection();
                    // Over HTTP/2 the reset belongs to one socket, and retrying on
                    // that socket repeats the handshake that was just refused.
                    // Parking it sends the worker back to `acquire`, which picks a
                    // socket that still works: without this the origin counted 174
                    // refusals and the download failed at 93.75%.
                    if let Some((pool, idx)) = socket.as_ref() {
                        pool.park(*idx);
                        return Err(format!("{CONGESTION_MARK}{seg_index}"));
                    }
                    // A reset we brought on ourselves is not a failing route, so it
                    // must not spend the retry budget that exists for real failures.
                    // Measured at a ceiling of eight: five retries per segment were
                    // being burned on refusals the budget itself provoked, and a
                    // download failed at a ceiling it should have settled under.
                    // With one URL there is nowhere to rotate to, so the wait is the
                    // only move — short, because the budget is what has to change.
                    if retry_budget >= MAX_RETRIES {
                        return Err(format!("{CONGESTION_MARK}{seg_index}"));
                    }
                    "network error".to_string()
                };
                let Some(attempt) =
                    record_retry(&segments_state, seg_index, why, retry_budget).await
                else {
                    return Err(format!("Segment {seg_index} network error: {e}"));
                };
                let wait = retry_delay_ms(attempt);
                if wait > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                }
                continue;
            }
        };

        // Asked for the middle, given the whole file: some servers do this once a
        // cached copy expires. The body is only usable by the segment that starts
        // where it starts.
        if use_range && start_offset > 0 && resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            if start_byte > 0 {
                let why = "server ignored the byte range".to_string();
                let Some(attempt) =
                    record_retry(&segments_state, seg_index, why.clone(), retry_budget).await
                else {
                    return Err(format!("Segment {seg_index}: {why}"));
                };
                let wait = retry_delay_ms(attempt).max(250);
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                continue;
            }
            restart(&mut segments_state.write().await[seg_index]);
            start_offset = 0;
            already_done = 0;
            sha = Sha256::new();
        }

        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dest_path)
            .await
            .map_err(|e| format!("Failed to open destination file: {e}"))?;

        file.seek(SeekFrom::Start(start_offset))
            .await
            .map_err(|e| format!("Failed to seek segment offset: {e}"))?;

        let mut stream = resp.bytes_stream();
        let mut window_bytes: u64 = 0;
        let mut window_start = Instant::now();
        let mut local_downloaded = already_done;
        // Where this window's time went: network wait / disk write / bandwidth-cap wait
        let (mut win_net, mut win_disk, mut win_throttle) = (0u128, 0u128, 0u128);

        let mut block = Block {
            file: file.into_std().await,
            sha,
            chunks: Vec::new(),
        };
        let mut gathered = 0usize;
        // Where this segment ended when it was last looked up. A thief can only move
        // it closer, and every flush looks again.
        let mut known_end = end_byte;

        let stop = loop {
            let wait_start = Instant::now();
            let next = tokio::select! {
                _ = cancel.cancelled() => Err(Stop::Cancelled),
                next = tokio::time::timeout(IDLE_READ, stream.next()) => match next {
                    Ok(Some(Ok(chunk))) => Ok(chunk),
                    Ok(Some(Err(_))) => Err(Stop::Dropped),
                    Ok(None) => Err(Stop::Finished),
                    // The socket is open and has gone quiet. The segment resumes from
                    // here rather than restarting.
                    Err(_) => Err(Stop::Silent),
                },
            };
            win_net += wait_start.elapsed().as_micros();

            let ended = match next {
                Ok(chunk) => {
                    let cap_start = Instant::now();
                    limiter.acquire(chunk.len()).await;
                    win_throttle += cap_start.elapsed().as_micros();
                    budget.note_bytes(chunk.len() as u64);
                    gathered += chunk.len();
                    block.chunks.push(chunk);
                    None
                }
                Err(stop) => Some(stop),
            };

            let at_end =
                use_range && start_byte + local_downloaded + gathered as u64 > known_end;
            if ended.is_none()
                && !at_end
                && gathered < FLUSH_BYTES
                && window_start.elapsed() < FLUSH_EVERY
            {
                continue;
            }

            if gathered > 0 {
                // Look at the end again, and claim what is about to be written in the
                // same breath: a thief may shorten this segment, but never below
                // bytes that are already on their way to disk.
                let take = {
                    let mut guard = segments_state.write().await;
                    let seg = &mut guard[seg_index];
                    let take = if use_range {
                        known_end = seg.end_byte;
                        (gathered as u64).min(seg.total_bytes().saturating_sub(local_downloaded))
                    } else {
                        gathered as u64
                    };
                    seg.claimed_bytes = local_downloaded + take;
                    take
                };
                gathered = 0;
                let disk_start = Instant::now();
                block = block.write(take as usize).await?;
                win_disk += disk_start.elapsed().as_micros();
                if local_downloaded == already_done && take > 0 {
                    // First bytes of this attempt: whatever silence was being waited
                    // out is over.
                    silence.answered();
                }
                local_downloaded += take;
                window_bytes += take;
            }

            let elapsed = window_start.elapsed().as_secs_f64();
            let mut sampled_bps: u64 = 0;
            {
                let mut guard = segments_state.write().await;
                guard[seg_index].downloaded_bytes = local_downloaded;
                if elapsed >= FLUSH_EVERY.as_secs_f64() {
                    let seg = &mut guard[seg_index];
                    // Smoothed on purpose. A raw 250 ms sample swings by 3x
                    // on a perfectly healthy link (bursts, scheduler jitter),
                    // and work-stealing compares speeds across segments — one
                    // noisy sample would make a fast connection look like a
                    // straggler and get a healthy download chopped in half.
                    let instant = (window_bytes as f64 / elapsed) as u64;
                    seg.speed_bps = if seg.speed_bps == 0 {
                        instant
                    } else {
                        (seg.speed_bps * 3 + instant) / 4
                    };
                    sampled_bps = seg.speed_bps;
                    let fastest = guard.iter().map(|s| s.speed_bps).max().unwrap_or(0);
                    let seg = &mut guard[seg_index];
                    if fastest > 0 && seg.speed_bps.saturating_mul(2) < fastest {
                        seg.slow_ms = seg.slow_ms.saturating_add((elapsed * 1000.0) as u32);
                    } else {
                        seg.slow_ms = 0;
                    }
                    // Offset and digest are written in the same breath, so
                    // resume always compares a hash against the exact prefix
                    // it was taken from.
                    seg.hash = Some(hex::encode(block.sha.clone().finalize()));
                    seg.hash_bytes = local_downloaded;
                    seg.net_ms = (win_net / 1000).min(u32::MAX as u128) as u32;
                    seg.disk_ms = (win_disk / 1000).min(u32::MAX as u128) as u32;
                    seg.throttle_ms = (win_throttle / 1000).min(u32::MAX as u128) as u32;
                    (win_net, win_disk, win_throttle) = (0, 0, 0);
                    window_bytes = 0;
                    window_start = Instant::now();
                }
            }

            if use_range && start_byte + local_downloaded > known_end {
                break Stop::Finished;
            }
            if let Some(stop) = ended {
                // The body ended cleanly but short of the range that was asked for.
                // Calling that finished would leave a hole in the file.
                if use_range && matches!(stop, Stop::Finished) {
                    break Stop::Dropped;
                }
                break stop;
            }

            // A throughput probe decided this address is sharing one bucket
            // and fewer sockets would carry the same bytes. Leave now, rather than
            // spending a whole segment proving it. The mirror gave us the bytes, so
            // this is not a failure and must not touch the route's health.
            if budget.should_yield(rank) {
                break Stop::Yield;
            }

            // The same window that feeds work-stealing also tells the
            // mirror table what this host is worth. Leaving is worth it
            // only when a peer was measured twice as fast, and only twice
            // per worker: a third move is a download that cannot decide.
            if sampled_bps > 0 {
                health.record_rate(url_index, sampled_bps);
                if may_reroute && health.switch_target(url_index).is_some() {
                    break Stop::Reroute;
                }
            }
        };

        // Everything received is on disk and counted by now, whatever the reason for
        // stopping. The speed of a finished segment stays: it is the only record of
        // what a healthy connection achieved, and try_steal_segment needs it.
        if !matches!(stop, Stop::Finished) {
            {
                let mut guard = segments_state.write().await;
                let seg = &mut guard[seg_index];
                seg.speed_bps = 0;
                seg.hash = Some(hex::encode(block.sha.clone().finalize()));
                seg.hash_bytes = local_downloaded;
            }
            *running = Some(RunningHash {
                seg: seg_index,
                bytes: local_downloaded,
                sha: block.sha.clone(),
            });
        }
        match stop {
            Stop::Cancelled => return Ok(()),
            Stop::Silent => {
                budget.on_silence();
                return Err(format!("{SILENCE_MARK}{seg_index}"));
            }
            Stop::Yield => return Err(format!("{YIELD_MARK}{seg_index}")),
            Stop::Reroute => return Err(format!("{REROUTE_MARK}{seg_index}")),
            Stop::Dropped => {
                let Some(attempt) = record_retry(
                    &segments_state,
                    seg_index,
                    "connection dropped mid-transfer".into(),
                    retry_budget,
                )
                .await
                else {
                    return Err(format!("Segment {seg_index} stream interrupted"));
                };
                // This one happened after bytes were written, so the origin did see the
                // request; back off from the first attempt.
                let wait = retry_delay_ms(attempt).max(250);
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                continue;
            }
            Stop::Finished => {}
        }

        let mut guard = segments_state.write().await;
        // Final digest, now covering the whole segment.
        guard[seg_index].hash = Some(hex::encode(block.sha.finalize()));
        guard[seg_index].hash_bytes = local_downloaded;
        guard[seg_index].completed = true;
        return Ok(());
    }
}

/// Forget what a segment has, so the next attempt fetches it from its first byte.
fn restart(seg: &mut SegmentState) {
    seg.downloaded_bytes = 0;
    seg.claimed_bytes = 0;
    seg.hash = None;
    seg.hash_bytes = 0;
}

async fn record_retry(
    segments_state: &Arc<RwLock<Vec<SegmentState>>>,
    seg_index: usize,
    reason: String,
    budget: u32,
) -> Option<u32> {
    let mut guard = segments_state.write().await;
    guard[seg_index].retries += 1;
    guard[seg_index].speed_bps = 0;
    guard[seg_index].last_error = Some(reason);
    let attempt = guard[seg_index].retries;
    (attempt <= budget).then_some(attempt)
}

#[cfg(test)]
mod tests {
    #[test]
    fn sixteen_sockets_going_quiet_are_one_round() {
        // The failure this guards against: a per-worker allowance multiplied the
        // patience by the pool size and the transfer sat "active" for minutes
        // after the host had stopped answering.
        let watch = SilenceWatch::default();
        let rounds: Vec<u32> = (0..16).map(|_| watch.note()).collect();
        assert!(
            rounds.iter().all(|&r| r == 1),
            "a simultaneous outage must count once, got {rounds:?}"
        );
    }

    use super::*;

    #[test]
    fn a_ranged_probe_reads_the_size_from_content_range() {
        // The bug this exists for: an origin that answers the ranged probe but
        // refuses HEAD. Its Content-Length is 1 - the length of the range we
        // asked for - and reading that as the file size ended a 256 MiB
        // download as a 1-byte file, reported as Done.
        assert_eq!(parse_content_range_total("bytes 0-0/268435456"), Some(268435456));
        assert_eq!(parse_content_range_total("bytes 0-0/1"), Some(1));
        // An unsatisfiable range still states the size.
        assert_eq!(parse_content_range_total("bytes */268435456"), Some(268435456));
        // "unknown" is not zero.
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
        assert_eq!(parse_content_range_total("garbage"), None);
    }

    fn seg(start: u64, end: u64, downloaded: u64, speed: u64) -> SegmentState {
        SegmentState {
            start_byte: start,
            end_byte: end,
            downloaded_bytes: downloaded,
            speed_bps: speed,
            // Every segment here has already been observed lagging for a while;
            // the freshness check itself is covered by its own test.
            slow_ms: SLOW_MS_BEFORE_STEAL,
            ..Default::default()
        }
    }

    #[test]
    fn retries_a_dead_connection_immediately_but_backs_off_after_that() {
        // Nothing was transferred on a connection reset before the request was
        // written, so the first retry must not wait at all.
        assert_eq!(retry_delay_ms(1), 0);
        assert!(retry_delay_ms(2) > 0);
        assert!(retry_delay_ms(3) > retry_delay_ms(2));
        assert!(retry_delay_ms(5) >= retry_delay_ms(4));
    }

    #[test]
    fn does_not_steal_while_everything_is_still_starting() {
        // All speeds are zero before the first 250 ms window closes. That is not
        // evidence that any segment is slow, and stealing here just fragments the
        // transfer.
        let mut segs = vec![seg(0, 8 << 20, 0, 0), seg(8 << 20, 16 << 20, 0, 0)];
        assert_eq!(try_steal_segment(&mut segs, 0), None);
    }

    #[test]
    fn does_not_steal_from_healthy_peers() {
        // Equal speeds and under a second from done: by the time a new connection is
        // up there is nothing left for it, so splitting helps nobody.
        let mut segs = vec![
            seg(0, 8 << 20, 5 << 20, 4 << 20),
            seg(8 << 20, 16 << 20, 5 << 20, 4 << 20),
        ];
        assert_eq!(try_steal_segment(&mut segs, 0), None);
    }

    #[test]
    fn steals_from_a_segment_that_is_far_behind() {
        // One connection is crawling at 1/8 the speed of its peers: bisect it and
        // hand the tail to a fresh connection.
        let mut segs = vec![
            seg(0, 4 << 20, 1 << 20, 8 << 20),
            seg(4 << 20, 8 << 20, 0, 1 << 20),
        ];
        let idx = try_steal_segment(&mut segs, 0).expect("a crawling segment should be stolen from");
        assert_eq!(idx, 2);
        assert!(segs[idx].stolen);
        // The tail is appended at the victim's old end, and the victim is cut back
        // to meet it exactly: no byte is covered twice, none is skipped.
        assert_eq!(segs[idx].end_byte, 8 << 20);
        assert_eq!(segs[1].end_byte + 1, segs[idx].start_byte);
    }

    #[test]
    fn ignores_a_slow_segment_with_nothing_left_to_split() {
        // Behind, but under the minimum split size: a steal would create a
        // fragment too small to be worth a new connection.
        let mut segs = vec![
            seg(0, 8 << 20, 4 << 20, 8 << 20),
            seg(8 << 20, (8 << 20) + 1024, 0, 1024),
        ];
        assert_eq!(try_steal_segment(&mut segs, 0), None);
    }

    #[test]
    fn ignores_a_single_noisy_sample() {
        // Every healthy link swings by 3x between 250 ms windows. One bad window is
        // not a congested connection, and splitting on it wastes bytes when the
        // segment is about to finish by itself.
        let mut segs = vec![
            seg(0, 8 << 20, 4 << 20, 8 << 20),
            seg(8 << 20, (8 << 20) + (900 << 10), 0, 1 << 20),
        ];
        segs[1].slow_ms = SLOW_MS_BEFORE_STEAL - 1;
        assert_eq!(try_steal_segment(&mut segs, 0), None);
    }

    #[test]
    fn steals_the_remaining_tail_below_a_megabyte() {
        // The tail of a congested connection is usually a few hundred KiB. A 1 MiB
        // floor would leave it to crawl alone, which is the whole scenario stealing
        // exists to fix, so the floor has to be lower than that.
        let mut segs = vec![
            seg(0, 8 << 20, 0, 8 << 20),
            seg(8 << 20, (8 << 20) + (700 * 1024) - 1, 0, 60 * 1024),
        ];
        let idx = try_steal_segment(&mut segs, 0).expect("a 700 KiB tail is still worth splitting");
        assert_eq!(idx, 2);
        let stolen = segs[idx].total_bytes();
        assert!(
            stolen >= MIN_STEAL_CHUNK,
            "stolen piece below the chunk floor"
        );
        assert_eq!(segs[1].end_byte + 1, segs[idx].start_byte);
        assert_eq!(segs[1].total_bytes() + stolen, 700 * 1024);
    }

    #[test]
    fn helps_the_connection_that_would_finish_last() {
        // Three healthy connections, none under half the speed of another. On a big
        // file the slowest still has 40 s to go when the first one is done.
        const MB: u64 = 1 << 20;
        let mut segs = vec![
            seg(0, 1000 * MB - 1, 1000 * MB, 16 * MB),
            seg(1000 * MB, 2000 * MB - 1, 800 * MB, 12 * MB),
            seg(2000 * MB, 3000 * MB - 1, 600 * MB, 10 * MB),
        ];
        segs[0].completed = true;
        for s in &mut segs {
            s.slow_ms = 0;
        }
        let idx = try_steal_segment(&mut segs, 16 * MB).expect("40 s left is worth a hand");
        assert_eq!(segs[2].end_byte + 1, segs[idx].start_byte, "taken from the last one");
        assert_eq!(segs[idx].end_byte, 3000 * MB - 1);
        // Cut by speed, so both sides end within a second of each other.
        let victim = secs_left(&segs[2]);
        let thief = segs[idx].total_bytes() as f64 / (16 * MB) as f64;
        assert!((victim - thief).abs() < 1.0, "victim {victim:.1} s, thief {thief:.1} s");
    }

    #[test]
    fn never_takes_bytes_that_are_being_written() {
        const MB: u64 = 1 << 20;
        let mut segs = vec![seg(0, 10 * MB - 1, MB, MB / 2)];
        segs[0].claimed_bytes = 9 * MB;
        let idx = try_steal_segment(&mut segs, 1000 * MB).expect("1 MiB is unclaimed");
        assert!(segs[idx].start_byte >= 9 * MB, "starts at {}", segs[idx].start_byte);
    }
}
