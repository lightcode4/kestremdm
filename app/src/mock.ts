/**
 * A browser-only stand-in for the Tauri bridge, so the interface can be opened,
 * screenshotted and reviewed without the Rust side running (`?mock=1`).
 * It deliberately lives outside the app code path: nothing here is imported
 * unless the query flag is present.
 */
import type { Diagnosis, DownloadTask, SegmentState, TelemetrySnapshot } from './types';

const MiB = 1024 * 1024;
const GiB = 1024 * MiB;

function segments(count: number, size: number, done: number, opts: { stolen?: number[]; retries?: Record<number, number> } = {}) {
  const per = Math.floor(size / count);
  const out: SegmentState[] = [];
  for (let i = 0; i < count; i += 1) {
    const start = i * per;
    const end = i === count - 1 ? size - 1 : start + per - 1;
    const total = end - start + 1;
    const filled = i < done ? total : i === done ? Math.floor(total * 0.42) : 0;
    const stolen = opts.stolen?.includes(i) ?? false;
    const retries = opts.retries?.[i] ?? 0;
    out.push({
      index: i,
      startByte: start,
      endByte: end,
      downloadedBytes: filled,
      speedBps: filled > 0 && filled < total ? 2.1 * MiB : 0,
      completed: filled >= total,
      retries,
      stolen,
      ttfbMs: 40 + ((i * 37) % 160),
      lastError: retries > 0 ? 'connection reset by peer' : null,
      netMs: 900,
      diskMs: 40,
      throttleMs: retries > 0 ? 260 : 0,
    });
  }
  return out;
}

function sum(segs: SegmentState[]) {
  return segs.reduce((n, s) => n + s.downloadedBytes, 0);
}

const httpSize = 4.94 * 1024 * MiB;
const httpSegs = segments(16, httpSize, 11, { stolen: [7, 13], retries: { 3: 2, 9: 1 } });

const torrentSize = 8.2 * 1024 * MiB;
const torrentSegs = segments(12, torrentSize, 8, { stolen: [4] });

const brokenSize = 114.44 * MiB;
const brokenSegs = segments(8, brokenSize, 2, { retries: { 2: 5, 5: 3 } });

const tasks: DownloadTask[] = [
  {
    id: 't1',
    url: 'https://cdn.example.org/releases/ubuntu-24.04.1-desktop-amd64.iso',
    mirrors: ['https://mirror-a.example.org/u.iso', 'https://mirror-b.example.org/u.iso'],
    filename: 'ubuntu-24.04.1-desktop-amd64.iso',
    host: 'cdn.example.org',
    destination: '/Users/Apple/Downloads/Images/ubuntu-24.04.1-desktop-amd64.iso',
    fileExists: true,
    totalBytes: httpSize,
    downloadedBytes: sum(httpSegs),
    speedBps: 11.9 * MiB,
    resumable: true,
    status: 'active',
    kind: 'http',
    segments: httpSegs,
    formatId: null,
    matchedRuleId: 'r1 · Images',
    proxy: 'socks5h://127.0.0.1:1080',
    pipelineNote: null,
    peers: null,
    sha256: null,
    expectedSha256: '9c1f5a0b7e2d4c8a1b3f6e9d2c5a8b1e4f7a0c3d6e9b2f5a8c1d4e7f0a3b6c9d',
    error: null,
    createdAt: '2026-12-11T09:02:00Z',
    updatedAt: '2026-12-11T09:14:00Z',
  },
  {
    id: 't2',
    url: 'magnet:?xt=urn:btih:3f2a1c',
    mirrors: [],
    filename: 'Big.Buck.Bunny.2160p.mkv',
    host: 'dht · 41 peers',
    destination: '/Users/Apple/Downloads/Big.Buck.Bunny.2160p.mkv',
    fileExists: false,
    totalBytes: torrentSize,
    downloadedBytes: sum(torrentSegs),
    speedBps: 3.9 * MiB,
    resumable: true,
    status: 'active',
    kind: 'torrent',
    segments: torrentSegs,
    formatId: null,
    matchedRuleId: null,
    pipelineNote: null,
    peers: 41,
    sha256: null,
    expectedSha256: null,
    error: null,
    createdAt: '2026-12-11T08:40:00Z',
    updatedAt: '2026-12-11T09:14:00Z',
  },
  {
    id: 't3',
    url: 'https://slow.example.com/broken.zip',
    mirrors: [],
    filename: 'broken.zip',
    host: 'slow.example.com',
    destination: '/Users/Apple/Downloads/broken.zip',
    fileExists: false,
    totalBytes: brokenSize,
    downloadedBytes: sum(brokenSegs),
    speedBps: 0,
    resumable: false,
    status: 'failed',
    kind: 'http',
    segments: brokenSegs,
    formatId: null,
    matchedRuleId: null,
    pipelineNote: null,
    peers: null,
    sha256: null,
    expectedSha256: null,
    error: 'Range not supported — restart only',
    createdAt: '2026-12-11T08:12:00Z',
    updatedAt: '2026-12-11T08:31:00Z',
  },
  {
    id: 't4',
    url: 'https://cdn.example.org/tools/ffmpeg-7.1.dmg',
    mirrors: [],
    filename: 'ffmpeg-7.1.dmg',
    host: 'cdn.example.org',
    destination: '/Users/Apple/Downloads/ffmpeg-7.1.dmg',
    fileExists: true,
    totalBytes: 96 * MiB,
    downloadedBytes: 96 * MiB,
    speedBps: 0,
    resumable: true,
    status: 'completed',
    kind: 'http',
    segments: segments(4, 96 * MiB, 4),
    formatId: null,
    matchedRuleId: null,
    pipelineNote: null,
    peers: null,
    sha256: 'a7f3c9e1b5d80246c3e9a1f7b4d80c26e5a9f1b3d7c04862af19b5e3d7c20468',
    expectedSha256: 'a7f3c9e1b5d80246c3e9a1f7b4d80c26e5a9f1b3d7c04862af19b5e3d7c20468',
    error: null,
    createdAt: '2026-12-11T07:55:00Z',
    updatedAt: '2026-12-11T08:01:00Z',
  },
];

// A library that spans a few days and file types, so the rail, the day headings and the
// queue positions have something to show. Dates are relative, so "Today" stays true.
const ago = (hours: number) => new Date(Date.now() - hours * 3600_000).toISOString();
const library: [string, number, number, DownloadTask['status']][] = [
  ['quarterly-report-q4.pdf', 3.2, 2, 'completed'],
  ['Kestrel field recordings.flac', 412, 5, 'completed'],
  ['node-v22.12.0.pkg', 76, 26, 'completed'],
  ['wallpapers-4k.zip', 1310, 29, 'completed'],
  ['Interstellar.Trailer.2160p.mp4', 880, 52, 'completed'],
  ['IMG_2041.heic', 4.1, 75, 'completed'],
  ['debian-12.8.0-amd64-netinst.iso', 631, 0.3, 'queued'],
  ['ubuntu-25.10-live-server.iso', 2900, 0.0, 'queued'],
  ['blender-4.3-macos-arm64.dmg', 402, 0.2, 'queued'],
  ['lecture-07-distributed-systems.mp4', 1240, 0.1, 'queued'],
];
for (const [i, [filename, mib, hours, status]] of library.entries()) {
  tasks.push({
    ...tasks[3],
    id: `lib${i}`,
    filename,
    url: `https://files.example.net/${encodeURIComponent(filename)}`,
    host: 'files.example.net',
    destination: `/Users/Apple/Downloads/${filename}`,
    fileExists: status === 'completed',
    totalBytes: Math.round(mib * MiB),
    downloadedBytes: status === 'completed' ? Math.round(mib * MiB) : 0,
    status,
    segments: [],
    sha256: null,
    expectedSha256: null,
    createdAt: ago(hours),
    updatedAt: ago(Math.max(0, hours - 0.2)),
    // One seed row demonstrates the engine holding a task for space, so the
    // design has a case to look at instead of a state only reachable by filling
    // a volume by hand.
    error:
      filename === 'ubuntu-25.10-live-server.iso'
        ? 'Waiting for space: 2.9 GB needed, 1.1 GB free after what is already running'
        : null,
  });
}

const diagnosis: Diagnosis = {
  bottleneck: 'perConnectionCap',
  headline: 'The server allows 12 sockets, so sixteen segments queue behind them.',
  facts: ['median first byte 92 ms', '3 segments retried', 'no speed cap', 'disk idle'],
  activeConnections: 12,
  throttledConnections: 4,
  medianTtfbMs: 92,
  networkPct: 88,
  diskPct: 4,
  throttlePct: 8,
};

let mockQueueHeld = false;

function snapshot(wander = 1): TelemetrySnapshot {
  const live = tasks.filter((t) => t.status === 'active');
  return {
    totalSpeedBps: live.reduce((n, t) => n + t.speedBps, 0) * wander,
    activeDownloads: live.length,
    activeSockets: 31,
    speedLimitBps: 15 * MiB,
    userSpeedLimitBps: null,
    callMode: false,
    autoCallMode: true,
    detectedCallApp: null,
    bridgePort: 9420,
    bridgeListening: true,
    bridgeError: null,
    // `?mock=1&settingsError=1` previews the notice for unreadable saved settings
    settingsError: new URLSearchParams(window.location.search).has('settingsError')
      ? 'Saved settings were unreadable (expected value at line 1 column 3); using defaults. The old file was kept as ~/Library/Application Support/kestremdm/settings.json.corrupt.'
      : null,
    bridgeToken: 'ks_mock_token_for_preview_only',
    queueHeld: mockQueueHeld,
    sidecars: { ytDlpAvailable: true, ffmpegAvailable: true, torrentBackend: 'libtorrent 2.0' },
    queueConfig: {
      maxConcurrentDownloads: 4,
      maxPerHost: 4,
      // `?mock=1&hours=1` previews the queue outside its active hours (opens in two hours)
      scheduleStartHour: new URLSearchParams(window.location.search).has('hours') ? (new Date().getHours() + 2) % 24 : null,
      scheduleEndHour: new URLSearchParams(window.location.search).has('hours') ? (new Date().getHours() + 8) % 24 : null,
    },
    rules: [],
    rssFeeds: [],
    downloads: [...tasks],
    diagnoses: { t1: diagnosis, t2: diagnosis, t3: diagnosis, t4: diagnosis },
    hostBudgets: {
      'cdn.example.org': {
        limit: 12,
        inFlight: 12,
        probe: {
          phase: 'baseline',
          yieldCap: 0,
          probes: 2,
          ceiling: 12,
          max: 64,
          bwBps: 12.6 * MiB,
          history: [
            { kind: 'engage', from: 24, to: 12, bwBps: 0 },
            { kind: 'keep', from: 24, to: 12, bwBps: 12.1 * MiB },
            { kind: 'engage', from: 12, to: 6, bwBps: 0 },
            { kind: 'revert', from: 6, to: 12, bwBps: 7.4 * MiB },
          ],
        },
      },
      'slow.example.com': {
        limit: 4,
        inFlight: 0,
        probe: {
          phase: 'trusted',
          yieldCap: 0,
          probes: 0,
          ceiling: 4,
          max: 64,
          bwBps: 0,
          history: [{ kind: 'keep', from: 8, to: 4, bwBps: 8.8 * MiB }],
        },
      },
    },
  };
}

export function installMockBridge() {
  const callbacks = new Map<number, (payload: unknown) => void>();
  const telemetry = new Set<number>();
  let nextId = 1;
  let tick = 0;

  const step = () => {
    tick += 1;
    for (const task of tasks) {
      if (task.status !== 'active') continue;
      task.segments.forEach((s) => {
        const total = s.endByte - s.startByte + 1;
        if (s.completed) return;
        s.downloadedBytes = Math.min(total, s.downloadedBytes + total * 0.006);
        s.speedBps = (1.4 + Math.sin(tick / 5 + s.index) * 0.9) * MiB;
        if (s.downloadedBytes >= total) s.completed = true;
      });
      task.downloadedBytes = sum(task.segments);
      task.speedBps = (task.kind === 'torrent' ? 3.9 : 11.9) * MiB;
    }
    // A little wander so the sparkline has a shape instead of a straight edge.
    const wander = 1 + Math.sin(tick / 6) * 0.15 + Math.sin(tick / 2.3) * 0.06;
    const snap = snapshot(wander);
    telemetry.forEach((id) => callbacks.get(id)?.({ event: 'telemetry:update', id: 0, payload: snap }));
    return snap;
  };

  const internals = {
    metadata: { currentWindow: { label: 'main' }, currentWebview: { windowLabel: 'main', label: 'main' } },
    transformCallback(cb: (payload: unknown) => void) {
      const id = nextId++;
      callbacks.set(id, cb);
      return id;
    },
    async invoke(cmd: string, args?: Record<string, unknown>) {
      if (cmd === 'get_snapshot') return snapshot();
      if (cmd === 'plugin:event|listen') {
        const handler = Number(args?.handler);
        // The menu bar drop-down (panel.html?mock=1) is shown open, its curve in the middle.
        if (args?.event === 'panel:open') setTimeout(() => callbacks.get(handler)?.({ event: 'panel:open', id: 0, payload: 170 }), 50);
        if (args?.event !== 'telemetry:update') return handler;
        telemetry.add(handler);
        // Prime the sparkline with a full minute of samples before going live.
        for (let i = 0; i < 60; i += 1) step();
        setInterval(step, 700);
        return args?.handler ?? 1;
      }
      if (cmd === 'plugin:event|unlisten') return null;
      if (cmd === 'disk_usage') {
        return { free: 512 * GiB - 178 * GiB, total: 512 * GiB, path: '/Users/you/Downloads' };
      }
      if (cmd === 'set_proxy') return null;
      if (cmd === 'detect_system_proxy') {
        // `?sysproxy=1` shows the branch where the machine does have one; the
        // default is a machine with nothing configured.
        if (new URLSearchParams(window.location.search).has('sysproxy')) {
          return {
            url: 'http://proxy.corp.example:3128',
            bypass: '*.local,169.254/16',
            pac: null,
            source: 'macOS network settings',
          };
        }
        return { url: null, bypass: '*.local,169.254/16', pac: null, source: 'macOS network settings' };
      }
      if (cmd === 'check_update') return { currentVersion: '0.3.0', latestVersion: '0.3.0', updateAvailable: false, releaseUrl: '' };
      if (cmd === 'check_duplicate') return null;
      if (cmd === 'probe_url')
        return {
          url: args?.url,
          filename: String(args?.url ?? '').split('/').pop() || 'file.bin',
          host: 'example.org',
          totalBytes: 512 * MiB,
          resumable: true,
          contentType: 'application/octet-stream',
          isStream: false,
        };
      if (cmd === 'expand_batch') {
        // Same shape as the engine: one link per line, [001-120] counts up with its padding.
        const out: string[] = [];
        for (const line of String(args?.input ?? '').split('\n').map((l) => l.trim()).filter(Boolean)) {
          const m = line.match(/\[(\d+)-(\d+)\]/);
          if (!m) {
            out.push(line);
            continue;
          }
          const [from, to] = [Number(m[1]), Number(m[2])];
          for (let n = from; n <= Math.min(to, from + 499); n++) out.push(line.replace(m[0], String(n).padStart(m[1].length, '0')));
        }
        return out;
      }
      if (cmd === 'grab_page_links') {
        await new Promise((r) => setTimeout(r, 600));
        const base = 'https://releases.example.com/v2/';
        return [
          ['kestrem-2.0-arm64.dmg', 'dmg', 'Apps'],
          ['kestrem-2.0-x64.msi', 'msi', 'Apps'],
          ['kestrem-2.0.tar.gz', 'gz', 'Archives'],
          ['release-notes.pdf', 'pdf', 'Documents'],
          ['demo-1080p.mp4', 'mp4', 'Video'],
          ['SHA256SUMS', '', 'Other'],
        ].map(([filename, extension, category]) => ({ url: base + filename, filename, extension, category }));
      }
      if (cmd === 'probe_stream') {
        await new Promise((r) => setTimeout(r, 500));
        return {
          url: args?.url,
          title: 'Launch day keynote: full recap',
          host: 'youtube.com',
          durationSecs: 2843,
          formats: [
            { formatId: '401', label: '2160p', ext: 'mp4', resolution: '3840x2160', filesizeApprox: 3.1 * 1024 * MiB },
            { formatId: '137', label: '1080p', ext: 'mp4', resolution: '1920x1080', filesizeApprox: 940 * MiB },
            { formatId: '136', label: '720p', ext: 'mp4', resolution: '1280x720', filesizeApprox: 410 * MiB },
            { formatId: '140', label: 'Audio only', ext: 'm4a', resolution: null, filesizeApprox: 44 * MiB },
          ],
        };
      }
      const byId = (id: unknown) => tasks.find((t) => t.id === id);
      if (cmd === 'pause_download') {
        const t = byId(args?.id);
        if (t && t.status === 'active') t.status = 'paused';
        return null;
      }
      if (cmd === 'resume_download') {
        const t = byId(args?.id);
        if (t && (t.status === 'paused' || t.status === 'failed')) t.status = 'active';
        return null;
      }
      if (cmd === 'test_route') {
        const proxy = (args?.proxy as string | null) ?? null;
        await new Promise((r) => setTimeout(r, 420));
        // `?routefail=1` makes the mock show the failure state, so both can be
        // reviewed without a proxy that actually refuses connections.
        if (new URLSearchParams(window.location.search).get('routefail') === '1') {
          return {
            via: proxy ?? 'direct',
            target: 'http://cp.cloudflare.com/generate_204',
            ok: false,
            status: null,
            ms: 0,
            error: 'client error (Connect): tcp connect error: Connection refused (os error 61)',
          };
        }
        return {
          via: proxy ?? 'direct',
          target: 'http://cp.cloudflare.com/generate_204',
          ok: true,
          status: 204,
          ms: 312,
          error: null,
        };
      }
      if (cmd === 'set_task_route') {
        const t = byId(args?.id);
        if (t) t.proxy = (args?.proxy as string | null) ?? null;
        return t?.proxy ?? null;
      }
      if (cmd === 'set_queue_held') {
        mockQueueHeld = Boolean(args?.held);
        return null;
      }
      if (cmd === 'pause_all') {
        tasks.forEach((t) => {
          if (t.status === 'active') t.status = 'paused';
        });
        return null;
      }
      if (cmd === 'remove_download') {
        const i = tasks.findIndex((t) => t.id === args?.id);
        if (i >= 0) tasks.splice(i, 1);
        return null;
      }
      if (cmd === 'add_download') {
        const req = (args?.req ?? {}) as { url?: string };
        const url = String(req.url ?? '');
        const name = decodeURIComponent(url.split(/[?#]/)[0].split('/').pop() || 'download.bin');
        const task: DownloadTask = {
          ...tasks[tasks.length - 1],
          id: `mock_${Date.now()}`,
          url,
          filename: name,
          host: (() => { try { return new URL(url).hostname; } catch { return 'unknown'; } })(),
          status: 'queued',
          downloadedBytes: 0,
          speedBps: 0,
          sha256: null,
          expectedSha256: null,
          segments: [],
          createdAt: new Date().toISOString(),
        };
        tasks.unshift(task);
        return task;
      }
      return null;
    },
  };

  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = internals;
  (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener: (_event: string, id: number) => telemetry.delete(id),
  };
}
