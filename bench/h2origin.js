#!/usr/bin/env node
// An HTTP/2 origin that meters *per connection*, the way a real CDN does.
//
// This is the server the h1 harness cannot emulate. On HTTP/1.1 "one connection"
// and "one request in flight" are the same thing, so a fixed number of segments
// implicitly sets the connection count. Over TLS + ALPN that link is broken: one
// socket carries many streams, all of which share whatever the server grants that
// socket. A client that puts all 16 segments on one h2 connection therefore gets
// one connection's worth of bandwidth no matter how many segments it planned.
//
// The bucket below lives on the session, not the stream, on purpose. That is the
// whole point of the measurement.
//
//   node bench/h2origin.js --size-mb 32 --per-conn 0.5 --latency-ms 30 --port 9443
//
// Endpoints mirror bench/origin.py: /bench.bin, /bench.bin.sha256, /__stats, /__reset.

const fs = require("fs");
const http2 = require("http2");
const path = require("path");
const crypto = require("crypto");
const { execFileSync } = require("child_process");

function arg(name, def) {
  const i = process.argv.indexOf(`--${name}`);
  return i > -1 ? process.argv[i + 1] : def;
}

const SIZE_MB = parseFloat(arg("size-mb", "32"));
const PER_CONN_MBS = parseFloat(arg("per-conn", "0.5"));
const LATENCY_MS = parseInt(arg("latency-ms", "30"), 10);
const PORT = parseInt(arg("port", "9443"), 10);
// How many sessions this edge will hold open at once. Zero means no ceiling. A
// CDN's per-IP limit is a limit on connections, and over h2 a connection can carry
// every stream a single download wants — so this measures something the h1 origin
// cannot: whether a client that opens sixteen sockets notices when the edge allows
// eight.
const MAX_SESSIONS = parseInt(arg("max-sessions", "0"), 10);
const TOTAL = Math.floor(SIZE_MB * 1024 * 1024);
const RATE = PER_CONN_MBS * 1024 * 1024; // bytes per second per connection
const TICK_MS = 10;

// Deterministic payload so a hash mismatch means a broken transfer, not a
// changing test.
const BODY = Buffer.alloc(TOTAL);
{
  let seed = 0x9e3779b9;
  for (let i = 0; i < TOTAL; i += 4) {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    BODY.writeUInt32LE(seed, i);
  }
}
const DIGEST = crypto.createHash("sha256").update(BODY).digest("hex");

const CERT_DIR = path.join(__dirname, ".certs");
const KEY = path.join(CERT_DIR, "key.pem");
const CRT = path.join(CERT_DIR, "cert.pem");

// A self-signed certificate that is made once and then forgotten is a trap: it
// was issued for two days, and three days later every h2 scenario failed in
// 30 ms with "Network probe failed (hash mismatch)" — the client refused the
// handshake, so nothing was downloaded to hash. Check the expiry, not existence.
function certIsFresh() {
  if (!fs.existsSync(KEY) || !fs.existsSync(CRT)) return false;
  try {
    // Exits 0 only if the certificate is still good for another hour.
    execFileSync("openssl", ["x509", "-in", CRT, "-noout", "-checkend", "3600"], {
      stdio: "ignore",
    });
    return true;
  } catch {
    return false;
  }
}

function ensureCert() {
  if (certIsFresh()) return;
  fs.mkdirSync(CERT_DIR, { recursive: true });
  execFileSync("openssl", [
    "req", "-x509", "-newkey", "rsa:2048", "-nodes",
    "-keyout", KEY, "-out", CRT, "-days", "30",
    "-subj", "/CN=localhost",
    "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1",
  ], { stdio: "ignore" });
}

let stats = { bytes_served: 0, requests: 0, connections: 0, refused: 0, max_concurrent_conns: 0, ticks: 0, tick_ms: 0 };
let recent = [];

function reset() {
  stats = { bytes_served: 0, requests: 0, connections: 0, refused: 0, max_concurrent_conns: 0, ticks: 0, tick_ms: 0 };
  recent = [];
  for (const s of sessions) s.bucket = 0;
}

const sessions = new Set();
let refusedTotal = 0;

function parseRange(header) {
  if (!header) return null;
  const m = /^bytes=(\d+)-(\d*)$/.exec(header.trim());
  if (!m) return null;
  const start = parseInt(m[1], 10);
  const end = m[2] === "" ? TOTAL - 1 : Math.min(parseInt(m[2], 10), TOTAL - 1);
  if (start > end) return null;
  return { start, end };
}

function serve(stream, session, headers) {
  const url = headers[":path"] || "/";
  if (url === "/__stats") {
    const body = Buffer.from(JSON.stringify({
      ...stats,
      live_sessions: sessions.size,
      live_jobs: [...sessions].reduce((n, x) => n + x.jobs.length, 0),
      recent_ranges: recent.slice(-40),
    }));
    stream.respond({ ":status": 200, "content-type": "application/json" });
    stream.end(body);
    return;
  }
  if (url === "/__reset") {
    reset();
    stream.respond({ ":status": 200 });
    stream.end("ok");
    return;
  }
  if (url === "/bench.bin.sha256") {
    const body = Buffer.from(`${DIGEST}  bench.bin\n`);
    stream.respond({ ":status": 200, "content-type": "text/plain", "content-length": body.length });
    stream.end(body);
    return;
  }
  if (url !== "/bench.bin") {
    stream.respond({ ":status": 404, "content-length": 0 });
    stream.end();
    return;
  }

  stats.requests++;
  if (headers[":method"] === "HEAD") {
    stream.respond({
      ":status": 200,
      "content-length": TOTAL,
      "accept-ranges": "bytes",
      "content-type": "application/octet-stream",
    });
    stream.end();
    return;
  }

  const range = parseRange(headers.range);
  const start = range ? range.start : 0;
  const end = range ? range.end : TOTAL - 1;

  stream.respond({
    ":status": range ? 206 : 200,
    "content-length": end - start + 1,
    "content-type": "application/octet-stream",
    "accept-ranges": "bytes",
  });
  if (range) {
    // Same shape as the h1 origin's `recent_ranges`: [start, end], so the harness
    // can compare them without knowing which origin produced them.
    recent.push([start, end]);
    if (recent.length > 400) recent.shift();
  }

  const job = { stream, session, pos: start, start, end, started: false, closed: false, sent: 0 };
  stream.on("close", () => { job.closed = true; });
  stream.on("end", () => {});
  stream.on("error", () => { job.closed = true; });
  jobs.push(job);
}

const jobs = [];

function tick() {
  const t0 = process.hrtime.bigint();
  stats.ticks++;
  const dt = TICK_MS / 1000;
  for (const s of sessions) {
    s.bucket = Math.min(s.bucket + RATE * dt, RATE * 0.15);
    if (!s.jobs.length) continue;
    // Round-robin the connection's allowance across its streams. One stream
    // asking for everything gets everything; eight asking get an eighth each.
    let guard = s.jobs.length * 8;
    while (s.bucket >= 4096 && guard-- > 0) {
      const job = s.jobs[s.rr % s.jobs.length];
      s.rr++;
      if (!job || job.closed) continue;
      // Integer bytes only. The bucket refills by a fractional amount; letting that
      // fraction into a byte offset writes 1048575.99 bytes and clips the last one,
      // which shows up as a short stream, a PROTOCOL_ERROR at the client, and a
      // retry that looks like a client bug. It took an hour to find.
      const want = Math.min(Math.floor(s.bucket), 64 * 1024, job.end - job.pos + 1);
      if (want <= 0) continue;
      const chunk = BODY.subarray(job.pos, job.pos + want);
      job.pos += want;
      s.bucket -= want;
      stats.bytes_served += want;
      job.sent += want;
      const drained = job.stream.write(chunk);
      if (job.pos > job.end) {
        const expect = job.end - job.start + 1;
        if (job.sent !== expect) {
          process.stderr.write(`short job: sent=${job.sent} expect=${expect} start=${job.start} end=${job.end}\n`);
        }
        job.stream.end();
        job.closed = true;
      }
      if (!drained) break;
    }
    s.jobs = s.jobs.filter((j) => !j.closed);
  }
  stats.tick_ms = Number(process.hrtime.bigint() - t0) / 1e6;
}

// Deliver a job's first byte only after the simulated TTFB.
function admit() {
  for (const job of jobs) {
    if (job.started) continue;
    job.started = true;
    const s = job.session;
    if (LATENCY_MS > 0) {
      setTimeout(() => { if (!job.closed && s.jobs.indexOf(job) === -1) s.jobs.push(job); }, LATENCY_MS);
    } else {
      s.jobs.push(job);
    }
  }
  jobs.length = 0;
}

ensureCert();

// A plain HTTP/1.1 port for the harness itself: nothing else in this file speaks
// h1, and a Python stats client cannot negotiate h2.
const statsServer = require("http").createServer((req, res) => {
  if (req.url === "/__stats") {
    const body = Buffer.from(JSON.stringify({
      ...stats,
      live_sessions: sessions.size,
      live_jobs: [...sessions].reduce((n, x) => n + x.jobs.length, 0),
      recent_ranges: recent.slice(-40),
    }));
    res.writeHead(200, { "content-type": "application/json" });
    res.end(body);
  } else if (req.url === "/__reset") {
    reset();
    res.end("ok");
  } else {
    res.writeHead(404);
    res.end();
  }
});

const server = http2.createSecureServer({
  key: fs.readFileSync(KEY),
  cert: fs.readFileSync(CRT),
  // h2 only: a client that cannot negotiate h2 has nothing to measure here, and
  // silently serving it h1 would hide that.
  allowHTTP1: false,
});

server.on("session", (session) => {
  if (MAX_SESSIONS > 0 && sessions.size >= MAX_SESSIONS) {
    // Refuse the way an edge does: no HTTP response, the socket goes away.
    refusedTotal++;
    stats.refused = refusedTotal;
    if (process.env.H2_TRACE) log(`refuse at ${Date.now() % 100000}ms total=${refusedTotal} live=${sessions.size}`);
    session.destroy();
    return;
  }
  const s = { bucket: 0, jobs: [], rr: 0, session };
  sessions.add(s);
  stats.connections++;
  stats.max_concurrent_conns = Math.max(stats.max_concurrent_conns, sessions.size);
  session.on("close", () => sessions.delete(s));
  session.on("error", () => sessions.delete(s));
});

server.on("stream", (stream, headers) => {
  serve(stream, [...sessions].find((s) => s.session === stream.session), headers);
});

statsServer.listen(PORT + 1, "127.0.0.1");

server.listen(PORT, "127.0.0.1", () => {
  log(`h2 origin on https://127.0.0.1:${PORT} · ${SIZE_MB} MB · ${PER_CONN_MBS} MiB/s per connection · ${LATENCY_MS} ms TTFB`
    + (MAX_SESSIONS > 0 ? ` · at most ${MAX_SESSIONS} sessions` : ""));
  log(`sha256 ${DIGEST}`);
});

setInterval(tick, TICK_MS);
setInterval(admit, 5);

function log(m) { process.stdout.write(m + "\n"); }
