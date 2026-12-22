import { useEffect, useMemo, useRef, useState, type CSSProperties } from 'react';
import MainView, { type Theme } from './MainView';
import { HourStrip, Segmented, SplitPreview, Stepper, Switch } from './ui';
import { MIB, formatBytes, formatEta, formatSpeed, progressPct } from './format';
import {
  KINDS,
  SORTS,
  clock,
  groupByDay,
  kindOf,
  libraryStats,
  queueLines,
  queueSchedule,
  sortDownloads,
  type Kind,
  type Sort,
} from './library';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type {
  DetectedProxy,
  DiskUsage,
  DownloadStatus,
  DownloadTask,
  GrabbedLink,
  QueueConfig,
  RoutingRule,
  RssFeed,
  RouteTest,
  StreamFormat,
  Bottleneck,
  StreamProbeResult,
  TelemetrySnapshot,
  UpdateCheckResult,
  UrlProbeResult,
} from './types';

function looksLikeStream(url: string): boolean {
  const lower = url.toLowerCase();
  return (
    lower.includes('youtube.com') ||
    lower.includes('youtu.be') ||
    lower.includes('vimeo.com') ||
    lower.includes('twitch.tv') ||
    lower.includes('.m3u8') ||
    lower.includes('.mpd')
  );
}

const UNDO_WINDOW_MS = 6000;
const HOURS = Array.from({ length: 24 }, (_, h) => h);

function newRule(defaultDir: string): RoutingRule {
  return {
    id: typeof crypto !== 'undefined' && 'randomUUID' in crypto ? crypto.randomUUID() : `rule-${Date.now()}`,
    name: 'New rule',
    enabled: true,
    domainContains: null,
    extensions: [],
    destinationDir: defaultDir,
    autoExtract: false,
    trashArchive: false,
    postCommand: null,
  };
}

/** Problems that would make a rule silently never match or misroute. Empty array = valid. */
function ruleProblems(rule: RoutingRule): string[] {
  const out: string[] = [];
  if (!rule.name.trim()) out.push('needs a name');
  if (!rule.destinationDir.trim()) out.push('needs a destination folder');
  if (rule.extensions.length === 0 && !(rule.domainContains ?? '').trim())
    out.push('needs file types or a domain, otherwise it never matches');
  return out;
}

const EMPTY_SNAPSHOT: TelemetrySnapshot = {
  totalSpeedBps: 0,
  activeDownloads: 0,
  activeSockets: 0,
  speedLimitBps: null,
  userSpeedLimitBps: null,
  callMode: false,
  autoCallMode: false,
  detectedCallApp: null,
  bridgePort: 9420,
  bridgeListening: false,
  bridgeError: null,
  settingsError: null,
  bridgeToken: '',
  sidecars: { ytDlpAvailable: false, ffmpegAvailable: false, torrentBackend: null },
  queueConfig: {
    maxConcurrentDownloads: 4,
    maxPerHost: 4,
    scheduleStartHour: null,
    scheduleEndHour: null,
  },
  rules: [],
  rssFeeds: [],
  downloads: [],
  diagnoses: {},
  hostBudgets: {},
};

// Cause → colour: amber for limits you chose or can work around, rose for problems,
// emerald when nothing on this side is holding the download back.
const BOTTLENECK_STYLE: Record<Bottleneck, { label: string; tone: string }> = {
  speedCap: { label: 'Your speed cap', tone: 'tc-warn bd-warn' },
  callMode: { label: 'Call Mode', tone: 'tc-warn bd-warn' },
  disk: { label: 'Disk', tone: 'tc-bad bd-bad' },
  serverPushback: { label: 'Server errors', tone: 'tc-bad bd-bad' },
  singleConnection: { label: 'No range support', tone: 'tc-warn bd-warn' },
  perConnectionCap: { label: 'Per-connection cap', tone: 'tc-warn bd-warn' },
  slowServer: { label: 'Slow server', tone: 'tc-warn bd-warn' },
  network: { label: 'Your connection', tone: 'tc-good bd-good' },
  measuring: { label: 'Measuring', tone: 'tc-1 bd-strong' },
};

/**
 * What the current value actually does, in one line.
 *
 * Two things were over-promising before this: "system" only read environment
 * variables, and torrents ignored the proxy entirely. Both now resolve against
 * the machine, so the note reports the machine's answer rather than the word.
 */
function torrentProxyNote(proxy: string, detected: DetectedProxy | null): string {
  const p = proxy.trim().toLowerCase();
  const explicit = p !== '' && p !== 'system' && p !== 'auto';

  if (explicit) {
    if (p.startsWith('socks5')) {
      return 'Torrents use rqbit over SOCKS, peer connections included. With only aria2 installed a torrent is refused rather than sent direct.';
    }
    if (p.startsWith('http://')) {
      return 'Torrents use aria2: the .torrent fetch, HTTP trackers and webseeds go through the proxy. Peer connections cannot.';
    }
    if (p.startsWith('https://')) {
      return 'Torrents are refused with an https:// proxy — aria2 only speaks plain http:// ones.';
    }
    return '';
  }

  // "system": report what was found, or say plainly that nothing was.
  if (!detected) return 'Reading this machine’s network settings…';
  const route = detected.url ? `Using ${detected.url} (${detected.source}).` : '';
  if (detected.pac && !detected.url) {
    return `A proxy auto-config file is set (${detected.pac}), which this app cannot run — downloads go direct. Set the proxy explicitly to route them.`;
  }
  if (!detected.url) {
    return 'This machine has no proxy configured, and no proxy in the environment — downloads go direct.';
  }
  const torrent =
    detected.url.startsWith('socks')
      ? ' Torrents go through it too, peers included (rqbit).'
      : ' Torrents use it for the .torrent fetch, trackers and webseeds; peer connections cannot.';
  return route + torrent;
}

function segmentColor(s: { completed: boolean; stolen: boolean; retries: number }): string {
  // A finished piece is normal, so it is quiet; colour marks the exception.
  if (s.completed) return 'bg-t2';
  if (s.retries > 0) return 'bg-bad';
  if (s.stolen) return 'bg-warn';
  return 'bg-acc';
}

type View = 'main' | 'telemetry';

function storedView(): View {
  return localStorage.getItem('kestrem.view') === 'telemetry' ? 'telemetry' : 'main';
}

function storedTheme(): Theme {
  const saved = localStorage.getItem('kestrem.theme');
  if (saved === 'light' || saved === 'dark') return saved;
  return window.matchMedia?.('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
}

export default function App() {
  const [snapshot, setSnapshot] = useState<TelemetrySnapshot>(EMPTY_SNAPSHOT);
  // The main view is the everyday one; telemetry is a keystroke away. Both
  // choices are remembered on this machine.
  const [view, setView] = useState<View>(storedView);
  const [theme, setTheme] = useState<Theme>(storedTheme);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [filter, setFilter] = useState<'all' | DownloadStatus>('all');
  const [query, setQuery] = useState('');
  // The telemetry view's own library filter and order; the main view keeps its own.
  const [tKind, setTKind] = useState<Kind | 'all'>('all');
  const [tSort, setTSort] = useState<Sort>('newest');

  // Add / Batch / Grabber modal state
  // `?add=1` (with ?mock=1) opens this dialog on boot so the design can be
  // screenshotted and reviewed like any other surface.
  const [showAdd, setShowAdd] = useState(
    () =>
      new URLSearchParams(window.location.search).get('mock') === '1' &&
      new URLSearchParams(window.location.search).get('add') === '1'
  );
  const [addMode, setAddMode] = useState<'single' | 'batch' | 'grabber'>('single');
  /** This download's route: the saved setting, forced direct, or its own URL. */
  const [taskRoute, setTaskRoute] = useState<'settings' | 'direct' | 'custom'>('settings');
  const [taskProxyUrl, setTaskProxyUrl] = useState('');
  const [newUrl, setNewUrl] = useState('');
  const [mirrorsText, setMirrorsText] = useState('');
  const [duplicateTask, setDuplicateTask] = useState<DownloadTask | null>(null);
  const [batchText, setBatchText] = useState('');
  const [batchPreview, setBatchPreview] = useState<string[]>([]);
  const [grabUrl, setGrabUrl] = useState('');
  const [grabbedLinks, setGrabbedLinks] = useState<GrabbedLink[]>([]);
  const [selectedGrabUrls, setSelectedGrabUrls] = useState<string[]>([]);
  const [grabbing, setGrabbing] = useState(false);
  const [newSegments, setNewSegments] = useState(16);
  const [streamProbe, setStreamProbe] = useState<StreamProbeResult | null>(null);
  const [selectedFormatId, setSelectedFormatId] = useState<string | null>(null);
  const [probingStream, setProbingStream] = useState(false);

  // Command Palette (Cmd+K) & Smart Clipboard Watcher & Updater
  const [showPalette, setShowPalette] = useState(false);
  const [paletteQuery, setPaletteQuery] = useState('');
  const [paletteCursor, setPaletteCursor] = useState(0);
  // Narrow windows: the telemetry inspector slides in over the list instead of taking a column.
  const [inspOpen, setInspOpen] = useState(false);
  useEffect(() => {
    let alive = true;
    const read = () => {
      invoke<DiskUsage>('disk_usage', { path: null })
        .then((d) => {
          if (alive) setDisk(d);
        })
        .catch(() => {
          if (alive) setDisk(null);
        });
    };
    read();
    const timer = window.setInterval(read, 30_000);
    // A window that comes back into focus has usually been away long enough
    // for the number to have moved.
    window.addEventListener('focus', read);
    return () => {
      alive = false;
      window.clearInterval(timer);
      window.removeEventListener('focus', read);
    };
  }, []);

  useEffect(() => {
    const mq = window.matchMedia('(max-width: 1180px)');
    const shut = () => setInspOpen(false);
    mq.addEventListener('change', shut);
    return () => mq.removeEventListener('change', shut);
  }, []);
  const [watchClipboard, setWatchClipboard] = useState(false);
  const [clipboardToastUrl, setClipboardToastUrl] = useState<string | null>(null);
  const lastClipRef = useRef<string>('');
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  // Free space on the volume downloads land on. Shown in the library rail and
  // used as a pre-flight warning: a transfer that cannot fit is worse than one
  // that never started.
  const [disk, setDisk] = useState<DiskUsage | null>(null);

  // Single error channel: nothing in this app fails silently
  const [toast, setToast] = useState<{ tone: 'error' | 'info'; text: string; id: number; ms: number } | null>(null);
  const toastTimer = useRef<number | undefined>(undefined);
  const [toastAction, setToastAction] = useState<{ label: string; run: () => void } | null>(null);

  // Removal is deferred so it can be undone: id -> pending timer + whether it was running
  const [pendingRemovals, setPendingRemovals] = useState<Record<string, boolean>>({});
  const removalTimers = useRef<Record<string, number>>({});

  // Pre-flight probe — know size / resumability / type before queueing
  const [preflight, setPreflight] = useState<UrlProbeResult | null>(null);
  const [probing, setProbing] = useState(false);
  const [expectedHash, setExpectedHash] = useState('');
  const [moreOpen, setMoreOpen] = useState(false);

  // Rules, Queue & RSS modal state
  const [showSettings, setShowSettings] = useState(false);
  const [editRules, setEditRules] = useState<RoutingRule[]>([]);
  const [editQueue, setEditQueue] = useState<QueueConfig>(EMPTY_SNAPSHOT.queueConfig);
  const [editFeeds, setEditFeeds] = useState<RssFeed[]>([]);
  const [editSpeedCap, setEditSpeedCap] = useState('');
  const [editProxy, setEditProxy] = useState('');
  /** Which browser's session stream downloads may borrow, '' for none. */
  const [editCookieBrowser, setEditCookieBrowser] = useState('');
  const [editPlaylist, setEditPlaylist] = useState(false);
  /** What "system" resolves to on this machine, read when Settings opens. */
  const [detectedProxy, setDetectedProxy] = useState<DetectedProxy | null>(null);
  // The last route test, and whether one is running. Cleared whenever the field
  // changes: a stale "HTTP 204" under a different address is a lie.
  const [routeTest, setRouteTest] = useState<RouteTest | null>(null);
  const [routeTesting, setRouteTesting] = useState(false);
  const [newFeedUrl, setNewFeedUrl] = useState('');
  const [newFeedFilter, setNewFeedFilter] = useState('');

  const [copiedToken, setCopiedToken] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [refreshUrlInput, setRefreshUrlInput] = useState('');
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [history, setHistory] = useState<number[]>(() => new Array(60).fill(0));
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  // Global Cmd/Ctrl+V paste & drag-and-drop URL capture
  useEffect(() => {
    const onPaste = (e: ClipboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA') return;
      const text = e.clipboardData?.getData('text')?.trim();
      if (!text) return;
      if (text.includes('http://') || text.includes('https://') || text.includes('magnet:?')) {
        e.preventDefault();
        setErrorMsg(null);
        setShowAdd(true);
        if (text.includes('\n') || text.includes('[')) {
          setAddMode('batch');
          handleExpandBatch(text);
        } else {
          setAddMode('single');
          setNewUrl(text);
        }
      }
    };
    window.addEventListener('paste', onPaste);
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && !e.shiftKey && e.key.toLowerCase() === 'n') {
        e.preventDefault();
        setShowPalette(false);
        setShowSettings(false);
        setAddMode('single');
        setShowAdd(true);
      } else if ((e.metaKey || e.ctrlKey) && (e.key === '1' || e.key === '2')) {
        e.preventDefault();
        setView(e.key === '1' ? 'main' : 'telemetry');
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPaletteQuery('');
        setPaletteCursor(0);
        setShowPalette((prev) => !prev);
      } else if (e.key === 'Escape') {
        // Every dialog shows an Esc keycap, so Esc closes whichever is open.
        setShowPalette(false);
        setShowAdd(false);
        setShowSettings(false);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('paste', onPaste);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, []);

  useEffect(() => {
    localStorage.setItem('kestrem.view', view);
    localStorage.setItem('kestrem.theme', theme);
    // Overscroll and window resizes show the body, so it follows the light theme too.
    document.body.style.background = view === 'main' && theme === 'light' ? '#f6f7f9' : '';
  }, [view, theme]);

  // Check for newer GitHub release once on boot
  useEffect(() => {
    invoke<UpdateCheckResult>('check_update')
      .then((res) => {
        if (res.updateAvailable) setUpdateInfo(res);
      })
      .catch((e) => {
        // Offline or GitHub unreachable: not worth interrupting the user over
        console.warn('Update check failed:', e);
      });
  }, []);

  // Opt-in Smart Clipboard Watcher
  useEffect(() => {
    if (!watchClipboard) return;
    const checkClip = async () => {
      try {
        const text = (await navigator.clipboard.readText()).trim();
        if (!text || text === lastClipRef.current) return;
        const looksDownloadable =
          text.startsWith('magnet:?') ||
          looksLikeStream(text) ||
          /^https?:\/\/\S+\.(zip|dmg|iso|exe|msi|pkg|tar\.gz|tgz|7z|pdf|mp4|mkv|mp3|deb|appimage)(\?.*)?$/i.test(
            text
          );
        if (looksDownloadable) {
          lastClipRef.current = text;
          setClipboardToastUrl(text);
        }
      } catch {
        // Clipboard permission unavailable when unfocused
      }
    };
    const timer = setInterval(checkClip, 2500);
    window.addEventListener('focus', checkClip);
    return () => {
      clearInterval(timer);
      window.removeEventListener('focus', checkClip);
    };
  }, [watchClipboard]);

  // Check duplicate URLs in real time inside Add URL modal
  useEffect(() => {
    const trimmed = newUrl.trim();
    if (!showAdd || !trimmed.startsWith('http')) {
      setDuplicateTask(null);
      return;
    }
    invoke<DownloadTask | null>('check_duplicate', { url: trimmed })
      .then((dup) => setDuplicateTask(dup))
      .catch(() => setDuplicateTask(null));
  }, [newUrl, showAdd]);

  // Pre-flight probe: debounce, then ask the server what this file actually is
  useEffect(() => {
    const trimmed = newUrl.trim();
    if (!showAdd || addMode !== 'single' || !/^https?:\/\//i.test(trimmed)) {
      setPreflight(null);
      setProbing(false);
      return;
    }
    let cancelled = false;
    setPreflight(null);
    setProbing(true);
    const timer = window.setTimeout(() => {
      invoke<UrlProbeResult>('probe_url', { url: trimmed })
        .then((res) => {
          if (!cancelled) setPreflight(res);
        })
        .catch(() => {
          // Probe is advisory only — a failure here must not block the download
        })
        .finally(() => {
          if (!cancelled) setProbing(false);
        });
    }, 450);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      setProbing(false);
    };
  }, [newUrl, showAdd, addMode]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;

    invoke<TelemetrySnapshot>('get_snapshot')
      .then((snap) => {
        setSnapshot(snap);
        if (snap.downloads.length > 0) setSelectedId(snap.downloads[0].id);
      })
      .catch((e) => fail('Loading the queue', e));

    listen<TelemetrySnapshot>('telemetry:update', (event) => {
      const snap = event.payload;
      setSnapshot(snap);
      setHistory((prev) => [...prev.slice(1), snap.totalSpeedBps / (1024 * 1024)]);
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch((e) => fail('Subscribing to live updates', e));

    return () => {
      if (unlisten) unlisten();
    };
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const dpr = window.devicePixelRatio || 1;
    canvas.width = rect.width * dpr;
    canvas.height = rect.height * dpr;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.scale(dpr, dpr);

    const w = rect.width;
    const h = rect.height;
    ctx.clearRect(0, 0, w, h);

    // Leave a strip at the top for the caption and a hair at the bottom so a
    // zero sample still sits on the baseline instead of the edge.
    const top = 20;
    const bottom = 6;
    const light = theme === 'light';
    const maxVal = Math.max(1, ...history) * 1.08;
    const step = w / (history.length - 1);
    // No traffic means no colour: an idle screen should not glow at zero.
    const live = Math.max(0, ...history) > 0.02;
    const stroke = snapshot.callMode
      ? light ? '#9a6200' : '#f5b14c'
      : live
        ? light ? '#0b8fa8' : '#38e1d0'
        : light ? 'rgba(16,19,26,0.25)' : 'rgba(255,255,255,0.2)';

    // An idle window draws a floor and nothing else. The grid and the zero
    // polyline together read as a chart that failed to plot; one hairline at
    // the value zero is honest about the value and about the missing data.
    ctx.strokeStyle = light ? 'rgba(16,19,26,0.08)' : 'rgba(255,255,255,0.05)';
    ctx.lineWidth = 1;
    if (live) {
      for (let i = 1; i < 3; i += 1) {
        const y = Math.round(top + ((h - top - bottom) / 3) * i) + 0.5;
        ctx.beginPath();
        ctx.moveTo(0, y);
        ctx.lineTo(w, y);
        ctx.stroke();
      }
    }

    const point = (v: number, i: number): [number, number] => [
      i * step,
      h - bottom - (v / maxVal) * (h - top - bottom),
    ];

    // A flat wash under the curve: no gradient, no glow.
    if (live) {
      ctx.beginPath();
      ctx.moveTo(0, h);
      history.forEach((v, i) => {
        const [x, y] = point(v, i);
        ctx.lineTo(x, y);
      });
      ctx.lineTo(w, h);
      ctx.closePath();
      ctx.fillStyle = snapshot.callMode
        ? light ? 'rgba(154,98,0,0.10)' : 'rgba(245,177,76,0.1)'
        : light ? 'rgba(11,143,168,0.09)' : 'rgba(56,225,208,0.09)';
      ctx.fill();
    }

    // The line itself — only when something actually moved.
    if (live) {
      ctx.beginPath();
      history.forEach((v, i) => {
        const [x, y] = point(v, i);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      });
      ctx.strokeStyle = stroke;
      ctx.lineWidth = 1.4;
      ctx.lineJoin = 'round';
      ctx.stroke();
    } else {
      ctx.beginPath();
      const y = Math.round(h - bottom) + 0.5;
      ctx.moveTo(0, y);
      ctx.lineTo(w, y);
      ctx.stroke();
    }

    // Leading edge: a dot on the newest sample, only while data is moving.
    if (live) {
      const [lx, ly] = point(history[history.length - 1], history.length - 1);
      ctx.beginPath();
      ctx.arc(lx - 1, ly, 2.2, 0, Math.PI * 2);
      ctx.fillStyle = stroke;
      ctx.fill();
    }
  }, [history, snapshot.callMode, theme]);

  function notify(
    tone: 'error' | 'info',
    text: string,
    action?: { label: string; run: () => void },
    durationMs?: number
  ) {
    const ms = durationMs ?? (tone === 'error' ? 7000 : 3500);
    setToast({ tone, text, id: Date.now(), ms });
    setToastAction(action ?? null);
    if (toastTimer.current) window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => {
      setToast(null);
      setToastAction(null);
    }, ms);
  }

  // Saved settings that failed to load mean the cap and schedule are back to
  // defaults. Say so once, long enough to read, instead of letting it look normal.
  const settingsErrorShown = useRef(false);
  useEffect(() => {
    if (snapshot.settingsError && !settingsErrorShown.current) {
      settingsErrorShown.current = true;
      notify('error', snapshot.settingsError, undefined, 15000);
    }
  }, [snapshot.settingsError]);

  function fail(action: string, e: unknown) {
    const msg = typeof e === 'string' ? e : e instanceof Error ? e.message : String(e);
    notify('error', `${action} failed — ${msg}`);
  }

  const callModeLabel: 'OFF' | 'AUTO' | 'FORCE' = snapshot.callMode
    ? 'FORCE'
    : snapshot.autoCallMode
      ? 'AUTO'
      : 'OFF';

  const stolenCount = useMemo(
    () => snapshot.downloads.reduce((n, d) => n + d.segments.filter((s) => s.stolen).length, 0),
    [snapshot.downloads]
  );

  const filteredDownloads = useMemo(() => {
    const list = snapshot.downloads.filter((d) => {
      if (d.id in pendingRemovals) return false;
      if (filter !== 'all' && d.status !== filter) return false;
      if (tKind !== 'all' && kindOf(d) !== tKind) return false;
      if (query && !d.filename.toLowerCase().includes(query.toLowerCase())) return false;
      return true;
    });
    return sortDownloads(list, tSort);
  }, [snapshot.downloads, filter, tKind, tSort, query, pendingRemovals]);
  const tGroups = useMemo(() => groupByDay(filteredDownloads, tSort), [filteredDownloads, tSort]);

  // Dialogs follow the chosen theme in the main view; over telemetry they stay dark.
  // Dialogs follow the app's theme everywhere. They used to be forced dark
  // while the telemetry view was up, so with the light theme chosen the
  // palette and the Add sheet opened as black slabs over a white page.
  const dialogTheme: Theme = theme;

  const visibleDownloads = useMemo(
    () => snapshot.downloads.filter((d) => !(d.id in pendingRemovals)),
    [snapshot.downloads, pendingRemovals]
  );

  const library = useMemo(() => libraryStats(visibleDownloads), [visibleDownloads]);
  const queueHeld = !!snapshot.queueHeld;
  const schedule = queueSchedule(snapshot);
  const tQueueLine = useMemo(
    () => queueLines(visibleDownloads, schedule, queueHeld),
    [visibleDownloads, schedule.open, schedule.start, queueHeld]
  );
  const anyActive = visibleDownloads.some((d) => d.status === 'active');
  const anyPaused = visibleDownloads.some((d) => d.status === 'paused');
  const finishedCount = visibleDownloads.filter((d) => d.status === 'completed').length;
  const waitingCount = visibleDownloads.filter((d) => d.status === 'queued').length;

  const selected = useMemo(() => {
    const visible = snapshot.downloads.filter((d) => !(d.id in pendingRemovals));
    return visible.find((d) => d.id === selectedId) ?? visible[0] ?? null;
  }, [snapshot.downloads, selectedId, pendingRemovals]);

  // What the add field holds, so the badge in it can say so as you type.
  const linkKind = useMemo(() => {
    const u = newUrl.trim().toLowerCase();
    if (!u) return { id: 'none', label: 'Link' };
    if (u.startsWith('magnet:')) return { id: 'magnet', label: 'Magnet' };
    if (/\.torrent(\?|$)/.test(u)) return { id: 'torrent', label: 'Torrent' };
    if (looksLikeStream(u)) return { id: 'stream', label: 'Video' };
    if (/^(https?|ftp):\/\//.test(u)) return { id: 'link', label: 'File' };
    return { id: 'bad', label: 'Link' };
  }, [newUrl]);
  const singlePiece = !!preflight && !preflight.resumable;
  const mirrorCount = mirrorsText.split('\n').filter((l) => /^https?:\/\//.test(l.trim())).length;
  // Mirrors and a checksum only mean something for a plain file link.
  const fileLink = !['magnet', 'torrent', 'stream'].includes(linkKind.id);
  const hashInvalid = fileLink && !!expectedHash.trim() && !/^[a-fA-F0-9]{64}$/.test(expectedHash.trim());

  // Pre-flight space gate. We know the volume's free bytes and, once probed, the
  // exact size — so the one failure worth catching before it starts (a transfer
  // that runs out of room near the end) is knowable now. It warns and relabels
  // rather than blocking: a user may be about to free space, or only want part of it.
  const spaceShort =
    !!disk && !!preflight?.totalBytes && addMode === 'single' && preflight.totalBytes > disk.free;
  const shortBy = spaceShort && disk && preflight?.totalBytes ? preflight.totalBytes - disk.free : 0;

  async function handleProbeStream() {
    if (!newUrl.trim()) return;
    setErrorMsg(null);
    setProbingStream(true);
    try {
      const result = await invoke<StreamProbeResult>('probe_stream', { url: newUrl.trim() });
      setStreamProbe(result);
      if (result.formats.length > 0) setSelectedFormatId(result.formats[0].formatId);
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setProbingStream(false);
    }
  }

  async function handleExpandBatch(text: string) {
    setBatchText(text);
    try {
      const expanded = await invoke<string[]>('expand_batch', { input: text });
      setBatchPreview(expanded);
    } catch {
      setBatchPreview([]);
    }
  }

  async function handleGrabPage() {
    if (!grabUrl.trim()) return;
    setErrorMsg(null);
    setGrabbing(true);
    try {
      const links = await invoke<GrabbedLink[]>('grab_page_links', { pageUrl: grabUrl.trim() });
      setGrabbedLinks(links);
      setSelectedGrabUrls(links.map((l) => l.url));
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setGrabbing(false);
    }
  }

  async function handleSubmitAdd() {
    setErrorMsg(null);
    try {
      if (addMode === 'grabber') {
        if (selectedGrabUrls.length === 0) return;
        await invoke<number>('add_batch_downloads', {
          urls: selectedGrabUrls,
          segments: newSegments,
        });
        setGrabUrl('');
        setGrabbedLinks([]);
        setSelectedGrabUrls([]);
        setShowAdd(false);
      } else if (addMode === 'batch') {
        if (batchPreview.length === 0) return;
        await invoke<number>('add_batch_downloads', {
          urls: batchPreview,
          segments: newSegments,
        });
        setBatchText('');
        setBatchPreview([]);
        setShowAdd(false);
      } else {
        if (!newUrl.trim()) return;
        const mirrors = fileLink
          ? mirrorsText
              .split('\n')
              .map((s) => s.trim())
              .filter((s) => s.startsWith('http://') || s.startsWith('https://'))
          : [];
        const task = await invoke<DownloadTask>('add_download', {
          req: {
            url: newUrl.trim(),
            mirrors,
            segments: newSegments,
            destinationDir: null,
            filename: streamProbe ? `${streamProbe.title}.mp4` : null,
            formatId: selectedFormatId ?? null,
            expectedSha256: fileLink && expectedHash.trim() ? expectedHash.trim().toLowerCase() : null,
            stream: false,
            headers: {},
            proxy:
              taskRoute === 'direct'
                ? 'direct'
                : taskRoute === 'custom' && taskProxyUrl.trim()
                  ? taskProxyUrl.trim()
                  : null,
          },
        });
        setSelectedId(task.id);
        setNewUrl('');
        setTaskRoute('settings');
        setTaskProxyUrl('');
        setMirrorsText('');
        setExpectedHash('');
        setPreflight(null);
        setDuplicateTask(null);
        setStreamProbe(null);
        setSelectedFormatId(null);
        setShowAdd(false);
      }
    } catch (e) {
      // The add form is open, so the error is shown inline there instead of a second toast
      setErrorMsg(String(e));
    }
  }

  function openAdd(url?: string) {
    setStreamProbe(null);
    setSelectedFormatId(null);
    setErrorMsg(null);
    setAddMode('single');
    if (url) setNewUrl(url);
    setShowAdd(true);
  }

  // Return in the main view's command bar: start straight away with the usual
  // defaults. Anything that needs a decision (a stream's format, a file that is
  // already in the queue) opens the full sheet instead, which explains why.
  async function quickAdd(url: string): Promise<boolean> {
    try {
      if (looksLikeStream(url) || (await invoke<DownloadTask | null>('check_duplicate', { url }))) {
        openAdd(url);
        return true;
      }
      const task = await invoke<DownloadTask>('add_download', {
        req: {
          url,
          mirrors: [],
          segments: newSegments,
          destinationDir: null,
          filename: null,
          formatId: null,
          expectedSha256: null,
          stream: false,
          headers: {},
        },
      });
      setSelectedId(task.id);
      notify(
        'info',
        snapshot.queueHeld
          ? `Queued ${task.filename}. The queue is held, so it starts when you release it.`
          : `Downloading ${task.filename}`
      );
      return true;
    } catch (e) {
      fail('Adding the download', e);
      return false;
    }
  }

  function openSettings() {
    setEditRules(snapshot.rules.map((r) => ({ ...r })));
    setEditQueue({ ...snapshot.queueConfig });
    setEditFeeds((snapshot.rssFeeds ?? []).map((f) => ({ ...f })));
    setEditSpeedCap(
      snapshot.userSpeedLimitBps ? String(+(snapshot.userSpeedLimitBps / MIB).toFixed(2)) : ''
    );
    setEditProxy(snapshot.proxy ?? '');
    setEditCookieBrowser(snapshot.streamCookieBrowser ?? '');
    setEditPlaylist(Boolean(snapshot.streamPlaylist));
    // Read-only: what the machine's own settings say, so the field can show the
    // answer instead of asking the user to trust the word "system".
    invoke<DetectedProxy>('detect_system_proxy')
      .then(setDetectedProxy)
      .catch(() => setDetectedProxy(null));
    setShowSettings(true);
  }

  const speedCapInvalid =
    editSpeedCap.trim() !== '' && !(Number(editSpeedCap) > 0 && Number.isFinite(Number(editSpeedCap)));
  // Same rule the engine enforces, so the field cannot save something it would
  // silently discard: empty, "system", or an explicit proxy URL.
  const proxyInvalid =
    editProxy.trim() !== '' &&
    !/^(system|auto|none|off|direct|https?:\/\/|socks5h?:\/\/|socks4:\/\/)/i.test(editProxy.trim());
  const scheduleInvalid =
    (editQueue.scheduleStartHour === null) !== (editQueue.scheduleEndHour === null) ||
    (editQueue.scheduleStartHour !== null && editQueue.scheduleStartHour === editQueue.scheduleEndHour);
  const invalidRules = editRules.filter((r) => ruleProblems(r).length > 0);
  const settingsDirty =
    showSettings &&
    (JSON.stringify(editRules) !== JSON.stringify(snapshot.rules) ||
      JSON.stringify(editQueue) !== JSON.stringify(snapshot.queueConfig) ||
      JSON.stringify(editFeeds) !== JSON.stringify(snapshot.rssFeeds ?? []) ||
      editSpeedCap !== (snapshot.userSpeedLimitBps ? String(+(snapshot.userSpeedLimitBps / MIB).toFixed(2)) : '') ||
      editProxy.trim() !== (snapshot.proxy ?? '') ||
      editCookieBrowser !== (snapshot.streamCookieBrowser ?? '') ||
      editPlaylist !== Boolean(snapshot.streamPlaylist));

  /// The same one request, for a row's own route. `null` means "whatever
  /// Settings resolves to", which is what the menu's "Follow Settings" means.
  async function testAnyRoute(proxy: string | null): Promise<RouteTest> {
    return invoke<RouteTest>('test_route', { proxy });
  }

  async function handleTestRoute() {
    setRouteTesting(true);
    try {
      const result = await invoke<RouteTest>('test_route', {
        proxy: editProxy.trim() === '' ? null : editProxy.trim(),
      });
      setRouteTest(result);
    } catch (e) {
      fail('Testing the route', e);
    } finally {
      setRouteTesting(false);
    }
  }

  async function handleSaveSettings() {
    if (speedCapInvalid || proxyInvalid || scheduleInvalid || invalidRules.length > 0) {
      notify('error', 'Fix the highlighted fields before saving.');
      return;
    }
    const failures: string[] = [];
    const capBps = editSpeedCap.trim() ? Math.round(Number(editSpeedCap) * MIB) : null;
    await invoke('set_speed_limit', { bps: capBps }).catch((e) =>
      failures.push(`speed limit (${String(e)})`)
    );
    const proxyValue = editProxy.trim() === '' ? null : editProxy.trim();
    await invoke('set_proxy', { proxy: proxyValue }).catch((e) =>
      failures.push(`proxy (${String(e)})`)
    );
    await invoke('set_stream_options', {
      cookieBrowser: editCookieBrowser || null,
      playlist: editPlaylist,
    }).catch((e) => failures.push(`media options (${String(e)})`));
    await invoke('save_rules', { rules: editRules }).catch((e) =>
      failures.push(`rules (${String(e)})`)
    );
    await invoke('set_queue_config', { config: editQueue }).catch((e) =>
      failures.push(`queue (${String(e)})`)
    );
    await invoke('save_rss_feeds', { feeds: editFeeds }).catch((e) =>
      failures.push(`feeds (${String(e)})`)
    );
    if (failures.length > 0) {
      notify('error', `Could not save: ${failures.join(', ')}`);
      return;
    }
    setShowSettings(false);
    notify('info', 'Settings saved');
  }

  function handleAddRssFeed() {
    const url = newFeedUrl.trim();
    if (!url) return;
    let name = 'RSS Feed';
    try {
      name = new URL(url).hostname;
    } catch {}
    setEditFeeds([
      ...editFeeds,
      {
        id: `rss_${Date.now()}`,
        name,
        url,
        filterContains: newFeedFilter.trim() || null,
        enabled: true,
        lastChecked: null,
      },
    ]);
    setNewFeedUrl('');
    setNewFeedFilter('');
  }

  // One control, three states: OFF → AUTO → FORCE → OFF
  async function cycleCallMode() {
    try {
      if (!snapshot.callMode && !snapshot.autoCallMode) {
        await invoke('set_auto_call_mode', { enabled: true });
        notify('info', 'Call Mode: AUTO — throttles only while Zoom/Meet/Discord is active');
      } else if (snapshot.autoCallMode && !snapshot.callMode) {
        await invoke('set_auto_call_mode', { enabled: false });
        await invoke('set_call_mode', { enabled: true });
        notify('info', 'Call Mode: FORCE — downloads throttled until you turn it off');
      } else {
        await invoke('set_call_mode', { enabled: false });
        await invoke('set_auto_call_mode', { enabled: false });
        notify('info', 'Call Mode: OFF — full speed on demand');
      }
    } catch (e) {
      fail('Changing call mode', e);
    }
  }

  // Changing a route is a statement about the next attempt, not the current one:
  // the engine refuses a running transfer, so the error it returns is shown as-is.
  async function rerouteTask(task: DownloadTask, proxy: string | null) {
    try {
      const applied = await invoke<string | null>('set_task_route', { id: task.id, proxy });
      notify(
        'info',
        applied
          ? `${task.filename}: ${applied === 'direct' ? 'direct, no proxy' : `via ${applied}`}`
          : `${task.filename}: route follows Settings`
      );
    } catch (e) {
      fail('Changing the route', e);
    }
  }

  async function toggleTask(task: DownloadTask) {
    if (task.status === 'active') {
      await invoke('pause_download', { id: task.id }).catch((e) => fail('Pause', e));
    } else if (task.status === 'paused' || task.status === 'failed') {
      await invoke('resume_download', { id: task.id }).catch((e) => fail('Resume', e));
    }
  }

  function copyBridgeToken() {
    if (!snapshot.bridgeToken) return;
    navigator.clipboard.writeText(snapshot.bridgeToken).then(() => {
      setCopiedToken(true);
      setTimeout(() => setCopiedToken(false), 1800);
    });
  }

  // Hide now, pause if running, and only really remove after the undo window closes.
  // Several at once (clear finished) share one timer and one Undo.
  async function removeMany(list: DownloadTask[], message: string) {
    if (list.length === 0) return;
    const wasActive: Record<string, boolean> = {};
    for (const task of list) {
      wasActive[task.id] = task.status === 'active';
      if (wasActive[task.id]) {
        await invoke('pause_download', { id: task.id }).catch(() => {
          // Pausing is best-effort here; the real remove below pauses again
        });
      }
    }
    const ids = list.map((t) => t.id);
    const key = ids.join('|');
    const forget = () =>
      setPendingRemovals((p) => {
        const next = { ...p };
        for (const id of ids) delete next[id];
        return next;
      });
    setPendingRemovals((p) => ({ ...p, ...wasActive }));
    removalTimers.current[key] = window.setTimeout(async () => {
      delete removalTimers.current[key];
      for (const task of list) {
        await invoke('remove_download', { id: task.id }).catch((e) => fail(`Removing ${task.filename}`, e));
      }
      forget();
    }, UNDO_WINDOW_MS);

    notify(
      'info',
      message,
      {
        label: 'Undo',
        run: () => {
          window.clearTimeout(removalTimers.current[key]);
          delete removalTimers.current[key];
          forget();
          for (const id of ids) {
            if (wasActive[id]) {
              invoke('resume_download', { id }).catch((e) => fail('Resuming after undo', e));
            }
          }
        },
      },
      UNDO_WINDOW_MS
    );
  }

  function removeTask(task: DownloadTask) {
    return removeMany([task], `Removed ${task.filename} from the queue`);
  }

  /* A range removes as one act: one undo window, one toast. Looping removeTask
     gave four timers and four Undo buttons for one keystroke. */
  function removeTasks(list: DownloadTask[]) {
    return removeMany(list, `Removed ${list.length} downloads from the queue`);
  }

  function clearFinished() {
    const done = visibleDownloads.filter((d) => d.status === 'completed');
    return removeMany(
      done,
      `Cleared ${done.length} finished download${done.length === 1 ? '' : 's'} from the list. The files stay on disk.`
    );
  }

  async function setQueueHeld(held: boolean) {
    try {
      await invoke('set_queue_held', { held });
      notify(
        'info',
        held
          ? 'Queue held. Running downloads carry on; nothing new starts until you release it.'
          : 'Queue released. Waiting downloads start now.'
      );
    } catch (e) {
      // The hold is applied even when saving it fails; say so rather than pretend it didn't happen.
      fail(held ? 'Holding the queue' : 'Releasing the queue', e);
    }
  }

  useEffect(() => {
    if (view !== 'telemetry' || showAdd || showSettings || showPalette) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const el = e.target as HTMLElement | null;
      if (el?.tagName === 'INPUT' || el?.tagName === 'TEXTAREA' || el?.tagName === 'SELECT' || el?.isContentEditable) return;
      if (e.key === 'Escape' && inspOpen) {
        setInspOpen(false);
      } else if ((e.key === 'h' || e.key === 'H') && !e.shiftKey) {
        e.preventDefault();
        setQueueHeld(!queueHeld);
      } else if (e.key === ' ' && e.shiftKey) {
        e.preventDefault();
        if (anyActive) pauseAll();
        else if (anyPaused) resumeAll();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  async function pauseAll() {
    await invoke('pause_all').catch((e) => fail('Pausing everything', e));
  }

  async function resumeAll() {
    const paused = visibleDownloads.filter((d) => d.status === 'paused');
    for (const d of paused) {
      await invoke('resume_download', { id: d.id }).catch((e) => fail(`Resuming ${d.filename}`, e));
    }
  }

  // The palette: actions first, then downloads, one list the arrow keys walk.
  type PaletteItem = { key: string; group: string; run: () => void; label?: string; glyph?: string; hint?: string; task?: DownloadTask };
  const paletteFlat: PaletteItem[] = (() => {
    if (!showPalette) return [];
    const q = paletteQuery.trim().toLowerCase();
    const close = (fn: () => void) => () => {
      setShowPalette(false);
      fn();
    };
    const actions: PaletteItem[] = [
      { key: 'add', group: 'Actions', glyph: '+', label: 'Add download', hint: '⌘N', run: close(() => openAdd()) },
      {
        key: 'hold',
        group: 'Actions',
        glyph: queueHeld ? '▶' : '❚❚',
        label: queueHeld ? 'Release the queue' : 'Hold the queue',
        hint: 'H',
        run: close(() => setQueueHeld(!queueHeld)),
      },
      ...(anyActive || anyPaused
        ? [
            {
              key: 'bulk',
              group: 'Actions',
              glyph: anyActive ? '❚❚' : '▶',
              label: anyActive ? 'Pause all downloads' : 'Resume all downloads',
              hint: '⇧Space',
              run: close(() => (anyActive ? pauseAll() : resumeAll())),
            },
          ]
        : []),
      ...(finishedCount > 0
        ? [{ key: 'clear', group: 'Actions', glyph: '⌫', label: `Clear ${finishedCount} finished`, run: close(clearFinished) }]
        : []),
      {
        key: 'call',
        group: 'Actions',
        glyph: '◐',
        label: `Call mode: ${callModeLabel === 'OFF' ? 'off' : callModeLabel === 'AUTO' ? 'auto' : 'force'} (change)`,
        run: close(cycleCallMode),
      },
      {
        key: 'view',
        group: 'Actions',
        glyph: '⇄',
        label: view === 'main' ? 'Open the telemetry view' : 'Open the main view',
        hint: view === 'main' ? '⌘2' : '⌘1',
        run: close(() => setView(view === 'main' ? 'telemetry' : 'main')),
      },
      ...(view === 'main'
        ? [
            {
              key: 'theme',
              group: 'Actions',
              glyph: '☼',
              label: theme === 'dark' ? 'Switch to light theme' : 'Switch to dark theme',
              run: close(() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))),
            },
          ]
        : []),
      { key: 'settings', group: 'Actions', glyph: '⚙', label: 'Settings', run: close(openSettings) },
    ].filter((a) => !q || a.label!.toLowerCase().includes(q));
    const tasks: PaletteItem[] = visibleDownloads
      .filter(
        (d) =>
          !q ||
          d.filename.toLowerCase().includes(q) ||
          d.host.toLowerCase().includes(q) ||
          d.url.toLowerCase().includes(q) ||
          (d.sha256 ?? '').toLowerCase().includes(q)
      )
      .slice(0, q ? 12 : 6)
      .map((d) => ({ key: d.id, group: 'Downloads', task: d, run: close(() => setSelectedId(d.id)) }));
    return [...actions, ...tasks];
  })();
  useEffect(() => {
    if (showPalette) document.getElementById(`pl-${paletteCursor}`)?.scrollIntoView({ block: 'nearest' });
  }, [paletteCursor, showPalette]);

  async function revealFile(path: string) {
    await invoke('reveal_in_folder', { path }).catch((e) => fail('Revealing in folder', e));
  }

  async function openDownloadedFile(path: string) {
    await invoke('open_file', { path }).catch((e) => fail('Opening file', e));
  }

  async function handleRefreshUrl(id: string) {
    if (!refreshUrlInput.trim()) return;
    await invoke('refresh_download_url', { id, newUrl: refreshUrlInput.trim() }).catch((e) =>
      fail('Resuming with new URL', e)
    );
    setRefreshUrlInput('');
  }

  function handleDrop(e: React.DragEvent) {
    e.preventDefault();
    setDragging(false);
    const text =
      e.dataTransfer.getData('text/uri-list') || e.dataTransfer.getData('text/plain') || '';
    const trimmed = text.trim();
    if (!trimmed) return;
    setErrorMsg(null);
    setShowAdd(true);
    if (trimmed.includes('\n') || trimmed.includes('[')) {
      setAddMode('batch');
      handleExpandBatch(trimmed);
    } else {
      setAddMode('single');
      setNewUrl(trimmed);
    }
  }

  // A 60-second window with no traffic at all is an absence, not a value.
  const idleChart = !history.some((v) => v > 0.02);

  // Largest first, so the library strip and the file-type rows below it read
  // in the same order — the strip is one ink and has no other way to say which
  // slice belongs to which type.
  const libRanked = [...library.stats].sort((a, b) => b.bytes - a.bytes);

  return (
    <div
      onDragOver={(e) => {
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={handleDrop}
      className="k-app"
      data-theme={theme}
    >
      {dragging && (
        <div className="pu-layer" data-theme={dialogTheme}>
        <div className="dl-drop" aria-hidden="true">
          <div className="dl-drop__card">
            <span className="dl-drop__arrow">↓</span>
            <b>Drop to download</b>
            <span className="dl-sub">A link, a magnet, or a list of links</span>
          </div>
        </div>
        </div>
      )}
      {view === 'main' ? (
        <MainView
          snapshot={snapshot}
          disk={disk}
          downloads={visibleDownloads}
          theme={theme}
          selectedId={selectedId}
          onSelect={setSelectedId}
          blocked={showAdd || showSettings || showPalette}
          callModeLabel={callModeLabel}
          onToggleTheme={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
          onOpenTelemetry={(id) => {
            if (id) setSelectedId(id);
            setView('telemetry');
          }}
          onQuickAdd={quickAdd}
          onOpenAdd={openAdd}
          onOpenSettings={openSettings}
          onCycleCallMode={cycleCallMode}
          onToggle={toggleTask}
          onRemove={removeTask}
          onRemoveMany={removeTasks}
          onReroute={rerouteTask}
          onTestRoute={testAnyRoute}
          onPauseAll={pauseAll}
          onResumeAll={resumeAll}
          onClearFinished={clearFinished}
          onSetQueueHeld={setQueueHeld}
          onReveal={revealFile}
          onOpenFile={openDownloadedFile}
        />
      ) : (
      <>
      {/* Header */}
      <header className="k-top">
        <div className="k-brand">
          <img src="/kestrel-mark.png" alt="KestremDM" />
          <div className="leading-tight">
            <b className="block">KestremDM</b>
            <span>segment engine</span>
          </div>
        </div>

        <div className="k-search">
          <svg
            width="12"
            height="12"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2.4"
            className="shrink-0 tc-2"
            aria-hidden="true"
          >
            <circle cx="11" cy="11" r="7" />
            <path d="m20 20-3.2-3.2" />
          </svg>
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter the queue"
            aria-label="Filter the queue"
          />
          <kbd onClick={() => { setPaletteQuery(''); setPaletteCursor(0); setShowPalette(true); }}>⌘K</kbd>
        </div>

        {updateInfo?.updateAvailable && (
          <button
            onClick={() => openDownloadedFile(updateInfo.releaseUrl)}
            className="k-btn"
            data-tone="good"
          >
            Update v{updateInfo.latestVersion} ↗
          </button>
        )}

        <div className="ml-auto flex items-center gap-2">
          <button onClick={() => setView('main')} className="k-btn" title="Back to the main view (⌘1)">
            ← Main<span className="k-wide"> view</span>
          </button>
          <button onClick={openSettings} className="k-btn" title="Rules, queue and schedule">
            <span className="k-wide">Rules &amp; </span>Queue
          </button>
          {snapshot.speedLimitBps !== null && (
            <button
              onClick={openSettings}
              title={`Bandwidth capped at ${formatSpeed(snapshot.speedLimitBps)} — click to change`}
              className="k-btn"
              data-tone="warn"
            >
              <span className="k-dot" style={{ opacity: 0.8 }} />
              Cap {formatSpeed(snapshot.speedLimitBps)}
            </button>
          )}
          <button
            onClick={cycleCallMode}
            title="Throttle downloads during calls — click to cycle OFF → AUTO (detect Zoom/Meet/Discord) → FORCE (always throttled)"
            className="k-btn"
            data-on={callModeLabel !== 'OFF'}
            data-tone={callModeLabel === 'FORCE' ? 'warn' : undefined}
          >
            <span
              className="k-dot"
              style={{ opacity: callModeLabel === 'OFF' ? 0.35 : 1 }}
            />
            Call · {callModeLabel === 'AUTO' ? 'Auto' : callModeLabel === 'FORCE' ? 'Force' : 'Off'}
            {snapshot.detectedCallApp ? ` (${snapshot.detectedCallApp})` : ''}
          </button>
          {anyActive || !anyPaused ? (
            <button
              onClick={() => pauseAll().then(() => anyActive && notify('info', 'All downloads paused'))}
              className="k-btn"
              title="Pause every download (⇧Space)"
              aria-label="Pause all"
            >
              ❚❚<span className="k-wide"> Pause all</span>
            </button>
          ) : (
            <button onClick={resumeAll} className="k-btn" data-on="true" title="Resume every paused download (⇧Space)" aria-label="Resume all">
              ▶<span className="k-wide"> Resume all</span>
            </button>
          )}
          <button
            onClick={() => {
              setStreamProbe(null);
              setSelectedFormatId(null);
              setErrorMsg(null);
              setShowAdd(true);
            }}
            className="k-btn k-btn--accent"
            title="Add a download (⌘N)"
          >
            + Add<span className="k-wide"> download</span>
          </button>
        </div>
      </header>

      {/* Telemetry strip */}
      <section className="k-stats">
        <div className="k-stat">
          <div className="k-stat__k">Downstream</div>
          <div
            className="k-stat__v"
            data-tone={snapshot.totalSpeedBps > 0 ? 'acc' : undefined}
          >
            {formatSpeed(snapshot.totalSpeedBps)}
          </div>
        </div>
        <div className="k-stat">
          <div className="k-stat__k">Open sockets</div>
          <div className="k-stat__v">
            {snapshot.activeSockets}
          </div>
        </div>
        <div className="k-stat">
          <div className="k-stat__k">Slots in use</div>
          <div
            className="k-stat__v"
            data-tone={snapshot.activeDownloads > 0 ? 'good' : undefined}
          >
            {snapshot.activeDownloads}
            <small> / {snapshot.queueConfig.maxConcurrentDownloads}</small>
          </div>
        </div>
        <div className="k-chart" data-idle={idleChart}>
          <span className="k-chart__tag">Downstream · last 60 s</span>
          {idleChart && <span className="k-chart__idle">idle</span>}
          <canvas ref={canvasRef} />
        </div>
      </section>

      {/* Main workspace */}
      <div className="k-work">
        {/* Sidebar */}
        <aside className="k-side">
          <div>
            <div className="k-side__label">Queue</div>
            <nav className="space-y-0.5">
              {(
                [
                  { key: 'all', label: 'All', tone: '#8b93a7' },
                  { key: 'active', label: 'Active', tone: 'var(--acc)' },
                  { key: 'verifying', label: 'Verifying', tone: '#a78bfa' },
                  { key: 'queued', label: 'Queued', tone: '#a9b2c6' },
                  { key: 'paused', label: 'Paused', tone: 'var(--warn)' },
                  { key: 'completed', label: 'Completed', tone: 'var(--good)' },
                  { key: 'failed', label: 'Failed', tone: 'var(--bad)' },
                ] as const
              ).map((entry) => (
                <button
                  key={entry.key}
                  onClick={() => setFilter(entry.key)}
                  className="k-filter"
                  data-active={filter === entry.key}
                  aria-current={filter === entry.key}
                >
                  <span className="k-filter__name">{entry.label}</span>
                  <span className="k-filter__count">
                    {entry.key === 'all'
                      ? snapshot.downloads.length
                      : snapshot.downloads.filter((d) => d.status === entry.key).length}
                  </span>
                </button>
              ))}
            </nav>

            <div className="k-side__label k-side__label--row mt-4">
              <span>Library</span>
              <span>{formatBytes(library.bytes)}</span>
            </div>
            {/* The strip is one ink, so a slice cannot be identified by colour.
                Rendering it largest-first, in the same order as the rows below,
                is what lets a slice be matched to a file type at all. */}
            {library.bytes > 0 && (
              <div
                className="k-strip"
                role="img"
                aria-label={libRanked
                  .map((k) => `${k.label} ${formatBytes(k.bytes)}`)
                  .join(', ')}
              >
                {libRanked.map((k) => (
                  <span
                    key={k.id}
                    data-k={k.id}
                    data-dim={tKind !== 'all' && tKind !== k.id ? 'true' : undefined}
                    style={{ flexGrow: Math.max(k.bytes, library.bytes * 0.01) }}
                  />
                ))}
              </div>
            )}
            <nav className="space-y-0.5" aria-label="File types">
              {libRanked
                .filter((st) => KINDS.some((x) => x.id === st.id))
                .map((st) => {
                const k = KINDS.find((x) => x.id === st.id)!;
                return (
                  <button
                    key={k.id}
                    onClick={() => setTKind(tKind === k.id ? 'all' : k.id)}
                    className="k-filter k-filter--kind"
                    data-k={k.id}
                    data-active={tKind === k.id}
                    aria-pressed={tKind === k.id}
                    title={`${k.label}: ${st.count} · ${formatBytes(st.bytes)}`}
                  >
                    <span className="k-filter__name">{k.label}</span>
                    <span className="k-filter__size">{formatBytes(st.bytes)}</span>
                  </button>
                );
              })}
            </nav>
          </div>

          <div className="k-health">
            {/* Window only. This row used to fold the manual hold into the
                same value ("held" / "open") while the Hold queue row below
                stated the same boolean the other way round ("held" / "off"),
                so one fact read as two, in contradictory words. */}
            <div className="k-health__row" title="Queued downloads start oldest first, inside the active hours">
              <span>Scheduler</span>
              <span className="k-health__val" data-tone={schedule.open ? undefined : 'warn'}>
                <span className="k-dot" style={{ opacity: schedule.open ? 1 : 0.25 }} />
                {schedule.open
                  ? snapshot.queueConfig.scheduleStartHour === null ||
                    snapshot.queueConfig.scheduleEndHour === null
                    ? 'any time'
                    : `open · ${String(snapshot.queueConfig.scheduleStartHour).padStart(2, '0')}–${String(snapshot.queueConfig.scheduleEndHour).padStart(2, '0')}`
                  : `opens ${String(schedule.start).padStart(2, '0')}:00`}
              </span>
            </div>
            <div className="k-health__row">
              <span>Waiting</span>
              <span className="k-health__val">
                {waitingCount} · {snapshot.queueConfig.maxConcurrentDownloads} at once
              </span>
            </div>
            <button
              onClick={() => setQueueHeld(!queueHeld)}
              className="k-health__act"
              data-tone={queueHeld ? 'warn' : undefined}
              role="switch"
              aria-checked={queueHeld}
              title={queueHeld ? 'Release the queue: waiting downloads start (H)' : 'Hold the queue: nothing new starts; running downloads carry on (H)'}
            >
              <span>Hold queue</span>
              <span className="k-health__val">
                <span className="k-dot" style={{ opacity: queueHeld ? 1 : 0.25 }} />
                {queueHeld ? 'held' : 'off'}
              </span>
            </button>
            {finishedCount > 0 && (
              <button
                onClick={clearFinished}
                className="k-health__act"
                title="Takes them off the list. The files stay on disk."
              >
                <span>Clear finished</span>
                <span className="k-health__val">{finishedCount}</span>
              </button>
            )}
            <div className="k-health__sep" />
            <div className="k-health__row">
              <span>Work-steal</span>
              <span className="k-health__val" data-tone={stolenCount > 0 ? 'warn' : undefined}>
                <span className="k-dot" style={{ opacity: stolenCount > 0 ? 1 : 0.2 }} />
                {stolenCount > 0 ? `${stolenCount} stolen` : 'idle'}
              </span>
            </div>
            <div className="k-health__row">
              <span>yt-dlp</span>
              <span
                className="k-health__val"
                data-tone={snapshot.sidecars.ytDlpAvailable ? 'good' : undefined}
              >
                <span className="k-dot" style={{ opacity: snapshot.sidecars.ytDlpAvailable ? 1 : 0.2 }} />
                {snapshot.sidecars.ytDlpAvailable ? 'ready' : 'missing'}
              </span>
            </div>
            <div className="k-health__row">
              <span>Torrent</span>
              <span
                className="k-health__val"
                data-tone={snapshot.sidecars.torrentBackend ? 'good' : undefined}
              >
                <span className="k-dot" style={{ opacity: snapshot.sidecars.torrentBackend ? 1 : 0.2 }} />
                {snapshot.sidecars.torrentBackend ?? 'missing'}
              </span>
            </div>
            <div
              className="k-health__row"
              title={
                snapshot.bridgeError
                  ? `Browser extension can't reach the app: ${snapshot.bridgeError}`
                  : snapshot.bridgeListening
                    ? `Listening on 127.0.0.1:${snapshot.bridgePort}`
                    : 'Bridge has not started'
              }
            >
              <span>Ext bridge</span>
              <span
                className="k-health__val"
                data-tone={snapshot.bridgeListening ? 'good' : snapshot.bridgeError ? 'bad' : undefined}
              >
                <span className="k-dot" style={{ opacity: snapshot.bridgeListening ? 1 : 0.2 }} />
                {snapshot.bridgeListening
                  ? `:${snapshot.bridgePort}`
                  : snapshot.bridgeError
                    ? 'down'
                    : 'starting'}
              </span>
            </div>
            {snapshot.bridgeError && (
              <div
                className="text-[10px] leading-snug select-text break-words line-clamp-2"
                style={{ color: 'var(--bad)' }}
                title={snapshot.bridgeError}
              >
                {snapshot.bridgeError}
              </div>
            )}
            <button
              onClick={() => setWatchClipboard((v) => !v)}
              className="k-health__act"
              data-on={watchClipboard}
              title="Queue a download when you copy a link (⇧⌘V)"
            >
              <span>Clip watch</span>
              <span className="k-health__val">
                <span className="k-dot" style={{ opacity: watchClipboard ? 1 : 0.25 }} />
                {watchClipboard ? 'on' : 'off'}
              </span>
            </button>
            {snapshot.bridgeToken && (
              <button onClick={copyBridgeToken} className="k-health__act" title="Copy the token the browser extension needs">
                <span>Ext token</span>
                <span className="k-health__val">{copiedToken ? 'copied ✓' : 'copy'}</span>
              </button>
            )}
          </div>
        </aside>

        {/* Queue */}
        <main className="k-rows">
          {visibleDownloads.length > 0 && (
            <div className="k-listbar">
              <span>
                {filteredDownloads.length} shown
                {tKind !== 'all' && (
                  <button className="k-listbar__chip" onClick={() => setTKind('all')} title="Show every type">
                    {KINDS.find((k) => k.id === tKind)?.label} ✕
                  </button>
                )}
              </span>
              <label className="k-listbar__sort">
                <span>Sort</span>
                <select value={tSort} onChange={(e) => setTSort(e.target.value as Sort)} aria-label="Sort downloads">
                  {SORTS.map((o) => (
                    <option key={o.id} value={o.id}>
                      {o.label}
                    </option>
                  ))}
                </select>
              </label>
            </div>
          )}
          {filteredDownloads.length === 0 ? (
            <div className="k-empty">
              {visibleDownloads.length > 0 ? (
                <>No downloads match this filter.</>
              ) : (
                <>
                  Nothing here yet. Drop a link anywhere, or hit <b>+ Add download</b> for HTTP files,
                  YouTube/HLS streams and magnets.
                </>
              )}
            </div>
          ) : (
            tGroups.map((g) => (
            <div key={g.key} className="k-group" role="group" aria-label={g.label ?? 'Downloads'}>
            {g.label && (
              <div className="k-day">
                <span>{g.label}</span>
                <span>
                  {g.rows.length} · {formatBytes(g.bytes)}
                </span>
              </div>
            )}
            {g.rows.map((d) => {
              const pct = progressPct(d);
              const isFailed = d.status === 'failed';
              return (
                <div
                  key={d.id}
                  onClick={() => {
                    setSelectedId(d.id);
                    setInspOpen(true);
                  }}
                  className="k-row"
                  data-sel={selected?.id === d.id}
                  data-failed={isFailed}
                >
                  <div className="k-row__head">
                    <span className="k-row__name">{d.filename}</span>
                    <span className="k-badge" data-kind={d.kind}>
                      {d.kind === 'torrent' ? 'BT' : d.kind}
                    </span>
                    <div className="ml-auto flex items-center gap-2 shrink-0">
                      <span
                        className="k-row__speed"
                        data-state={
                          d.status === 'active'
                            ? 'live'
                            : isFailed
                              ? 'failed'
                              : d.status === 'queued' && (queueHeld || !schedule.open)
                                ? 'held'
                                : 'idle'
                        }
                      >
                        {d.status === 'active'
                          ? formatSpeed(d.speedBps)
                          : d.status === 'queued'
                            ? (tQueueLine[d.id] ?? d.status)
                            : d.status === 'completed'
                              ? `done ${clock(d.updatedAt)}`
                              : d.status}
                      </span>
                      {d.status !== 'completed' ? (
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            toggleTask(d);
                          }}
                          title={d.status === 'active' ? 'Pause' : 'Resume'}
                          aria-label={d.status === 'active' ? `Pause ${d.filename}` : `Resume ${d.filename}`}
                          className="k-iconbtn"
                        >
                          {d.status === 'active' ? (
                            <svg width="11" height="11" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                              <rect x="7" y="5" width="3.6" height="14" rx="1" />
                              <rect x="13.4" y="5" width="3.6" height="14" rx="1" />
                            </svg>
                          ) : (
                            <svg width="11" height="11" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                              <path d="M8 5.2v13.6L19 12z" />
                            </svg>
                          )}
                        </button>
                      ) : (
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            revealFile(d.destination);
                          }}
                          title="Reveal in Finder / Explorer"
                          aria-label={`Reveal ${d.filename}`}
                          className="k-iconbtn"
                          data-tone="good"
                        >
                          {/* Was "⌕" — the telephone-recorder glyph, which has
                              nothing to do with opening a folder and collapsed
                              into a loop with a tail at 10px. */}
                          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" aria-hidden="true">
                            <path d="M3 7.5A1.5 1.5 0 0 1 4.5 6h4.2l2 2.6h7.8A1.5 1.5 0 0 1 20 10.1v7.4a1.5 1.5 0 0 1-1.5 1.5h-14A1.5 1.5 0 0 1 3 17.5z" />
                          </svg>
                        </button>
                      )}
                      <button
                        onClick={(e) => {
                          e.stopPropagation();
                          removeTask(d);
                        }}
                        title="Remove from queue (undoable)"
                        aria-label={`Remove ${d.filename} from queue`}
                        className="k-iconbtn"
                        data-tone="bad"
                      >
                        ✕
                      </button>
                    </div>
                  </div>

                  <div className="k-meta">
                    <span className="k-meta__l">
                      {d.host}
                      <span className="k-sep">·</span>
                      {d.peers !== null ? `${d.peers} peers` : `${d.segments.length} segments`}
                      {d.segments.some((s) => s.stolen) && (
                        <>
                          <span className="k-sep">·</span>
                          <span className="k-meta__warn">
                            {d.segments.filter((s) => s.stolen).length} stolen
                          </span>
                        </>
                      )}
                      {d.status !== 'completed' && (
                        <>
                          <span className="k-sep">·</span>
                          <span className={d.resumable ? undefined : 'k-meta__warn'}>
                            {d.resumable ? 'resumable' : 'no-resume'}
                          </span>
                        </>
                      )}
                    </span>
                    <span className="k-meta__r">
                      {formatBytes(d.downloadedBytes)} / {d.totalBytes ? formatBytes(d.totalBytes) : '?'}
                      <span className="k-sep"> · </span>
                      {pct >= 99.95 ? '100' : pct.toFixed(1)}%
                      {d.status === 'active' && d.speedBps > 0 && d.totalBytes && (
                        <>
                          <span className="k-sep"> · </span>
                          <span style={{ color: 'var(--text-2)' }}>
                            {formatEta((d.totalBytes - d.downloadedBytes) / d.speedBps)} left
                          </span>
                        </>
                      )}
                    </span>
                  </div>

                  {/* Segment ticks, one per segment, width = that segment's
                      progress. Last in the row so the strip is the row's floor:
                      between the name and the meta line it cut the row in half
                      and read as a divider. A clean finish has nothing to show,
                      so it fades to a hairline. */}
                  <div
                    className="k-bar"
                    data-live={d.status === 'active'}
                    data-quiet={
                      d.status === 'completed' &&
                      !d.segments.some((s) => s.stolen || s.retries > 0)
                    }
                  >
                    {d.segments.map((s) => {
                      const total = s.endByte >= s.startByte ? s.endByte - s.startByte + 1 : 0;
                      const sp = s.completed
                        ? 100
                        : total > 0
                          ? Math.min(100, (s.downloadedBytes / total) * 100)
                          : 0;
                      // Stolen and retried outrank done. A finished row whose
                      // segments were mostly stolen used to be kept out of the
                      // "quiet" case and then painted uniform grey, so the strip
                      // appeared for no reason and carried nothing.
                      const state =
                        s.retries > 0 ? 'retried' : s.stolen ? 'stolen' : s.completed ? 'done' : 'live';
                      return (
                        <span key={s.index} className="k-bar__seg">
                          <span className="k-bar__fill" data-s={state} style={{ width: `${sp}%` }} />
                        </span>
                      );
                    })}
                  </div>
                </div>
              );
            })}
            </div>
            ))
          )}
        </main>

        {/* Transfer inspector */}
        {inspOpen && <div className="k-insp-scrim" onClick={() => setInspOpen(false)} aria-hidden="true" />}
        <aside className="k-insp" data-open={inspOpen || undefined}>
          <button className="k-insp__close k-iconbtn" onClick={() => setInspOpen(false)} aria-label="Close the inspector" title="Close (Esc)">
            ✕
          </button>
          {!selected ? (
            <div className="k-empty">
              Select a download to watch its segments, connections and first-byte times live.
            </div>
          ) : (
            <>
              <div>
                <div className="k-eyebrow">Transfer inspector</div>
                <div className="k-insp__title">{selected.filename}</div>
                <div className="k-insp__host">{selected.host}</div>
                {(() => {
                  const budget = snapshot.hostBudgets?.[selected.host];
                  if (!budget) return null;
                  // The number the engine settled on for this host. A limit below
                  // sixteen means the host pushed back and the engine is staying
                  // under what it will take, which is the difference between a
                  // slow download and a failed one.
                  const pushedBack = budget.limit < 16;
                  return (
                    <div className="mt-2 flex items-center gap-2">
                      <span className="k-pill" data-tone={pushedBack ? 'warn' : 'acc'}>
                        {budget.inFlight} / {budget.limit} sockets
                      </span>
                      {pushedBack && (
                        <span className="text-[10.5px] tc-2">
                          host resets above {budget.limit}
                        </span>
                      )}
                    </div>
                  );
                })()}
              </div>

              {(() => {
                const probe = snapshot.hostBudgets?.[selected.host]?.probe;
                if (!probe) return null;
                // What the engine decided, not just where it landed. Every keep
                // and revert is the engine changing its mind about this host on
                // evidence, so the newest few are worth showing as a trace.
                const PHASE: Record<string, { label: string; hint: string }> = {
                  warm: { label: 'sampling', hint: 'measuring the rate before touching the pool' },
                  baseline: { label: 'settled', hint: 'rate held, pool unchanged' },
                  probing: { label: 'halved', hint: 'running on a smaller pool to see if the rate holds' },
                  trusted: { label: 'trusted', hint: 'this host gives each connection its own bandwidth' },
                };
                const phase = PHASE[probe.phase] ?? PHASE.baseline;
                const cap = probe.yieldCap > 0 ? probe.yieldCap : probe.ceiling;
                return (
                  <section aria-label="Host budget" className="k-card space-y-2">
                    <div className="flex items-center justify-between gap-2">
                      <span className="k-eyebrow">Sockets to this host</span>
                      <span
                        className="text-[10px] font-mono px-1.5 py-0.5 rounded border bd-line tc-1"
                        title={phase.hint}
                      >
                        {phase.label}
                      </span>
                    </div>
                    <p className="text-[12.5px] leading-snug tc-0 select-text">
                      {cap} of {probe.max} sockets
                      {probe.probes > 0 && ` · ${probe.probes} probe${probe.probes === 1 ? '' : 's'}`}
                      {probe.bwBps > 0 && ` · ${formatSpeed(probe.bwBps)} per host`}
                    </p>
                    {probe.history.length > 0 && (
                      <ol className="space-y-1">
                        {probe.history.map((e, i) => (
                          <li
                            key={i}
                            className="flex items-center gap-2 text-[10.5px] font-mono tc-1"
                          >
                            <span
                              className={
                                e.kind === 'keep'
                                  ? 'tc-good'
                                  : e.kind === 'revert'
                                    ? 'tc-bad'
                                    : 'tc-acc'
                              }
                            >
                              {e.kind}
                            </span>
                            <span className="tc-1">
                              {e.from} → {e.to}
                            </span>
                            {e.bwBps > 0 && <span className="tc-3">{formatSpeed(e.bwBps)}</span>}
                          </li>
                        ))}
                      </ol>
                    )}
                  </section>
                );
              })()}

              {(() => {
                const dx = snapshot.diagnoses?.[selected.id];
                if (selected.status !== 'active') return null;
                if (!dx) {
                  return selected.kind !== 'http' ? (
                    <div className="text-[11px] font-mono tc-2">
                      Speed diagnosis covers direct downloads.{' '}
                      {selected.kind === 'stream' ? 'Streams' : 'Torrents'} are fetched by{' '}
                      {selected.kind === 'stream' ? 'yt-dlp' : 'the torrent backend'}.
                    </div>
                  ) : null;
                }
                const style = BOTTLENECK_STYLE[dx.bottleneck];
                return (
                  <section aria-label="Why this speed" className="k-card k-card--accent space-y-2">
                    <div className="flex items-center justify-between gap-2">
                      <span className="k-eyebrow">Why this speed</span>
                      <span className={`text-[10px] font-mono px-1.5 py-0.5 rounded border ${style.tone}`}>
                        {style.label}
                      </span>
                    </div>
                    <p className="text-[12.5px] leading-snug tc-0 select-text">{dx.headline}</p>
                    {dx.facts.length > 0 && (
                      <p className="text-[10.5px] font-mono tc-2 select-text">
                        {dx.facts.join(' · ')}
                      </p>
                    )}
                    {dx.networkPct + dx.diskPct + dx.throttlePct > 0 && (
                      <div className="space-y-1.5">
                        <div
                          className="flex h-1 rounded-full overflow-hidden bg-wash1"
                          role="img"
                          aria-label={`Time spent: network ${dx.networkPct}%, disk ${dx.diskPct}%, waiting on cap ${dx.throttlePct}%`}
                        >
                          <div className="bg-acc" style={{ width: `${dx.networkPct}%` }} />
                          <div className="bg-bad" style={{ width: `${dx.diskPct}%` }} />
                          <div className="bg-warn" style={{ width: `${dx.throttlePct}%` }} />
                        </div>
                        <div className="flex gap-3 text-[10px] font-mono tc-2">
                          <span>
                            <span className="tc-acc">■</span> network {dx.networkPct}%
                          </span>
                          <span>
                            <span className="tc-bad">■</span> disk {dx.diskPct}%
                          </span>
                          <span>
                            <span className="tc-warn">■</span> cap wait {dx.throttlePct}%
                          </span>
                        </div>
                      </div>
                    )}
                  </section>
                );
              })()}

              <div>
                <div className="flex items-center justify-between mb-2">
                  <span className="k-eyebrow">
                    {selected.kind === 'torrent' ? 'Pieces' : 'Connections'} · {selected.segments.length}
                  </span>
                  <span className="flex gap-3 text-[9.5px] font-mono tc-2">
                    <span>
                      <span style={{ color: 'var(--text-3)' }}>■</span> done
                    </span>
                    <span>
                      <span style={{ color: 'var(--warn)' }}>■</span> stolen
                    </span>
                    <span>
                      <span style={{ color: 'var(--bad)' }}>■</span> retried
                    </span>
                  </span>
                </div>
                <div className="flex gap-3">
                  {/* One strip mapped to byte offset: top = byte 0, bottom = end of file */}
                  <div
                    className="k-segmap"
                    role="img"
                    aria-label="File map by byte offset"
                    title="Whole file, top = start, bottom = end"
                  >
                    {(() => {
                      const fileEnd = Math.max(1, ...selected.segments.map((x) => x.endByte + 1));
                      return selected.segments.map((s) => {
                        const total = s.endByte >= s.startByte ? s.endByte - s.startByte + 1 : 0;
                        const done = s.completed ? total : Math.min(total, s.downloadedBytes);
                        return (
                          <i
                            key={s.index}
                            className={segmentColor(s)}
                            style={{
                              top: `${(s.startByte / fileEnd) * 100}%`,
                              height: `${Math.max(0.4, (done / fileEnd) * 100)}%`,
                            }}
                          />
                        );
                      });
                    })()}
                  </div>
                  <div className="k-seglist flex-1 min-w-0">
                    <div
                      className="k-seghead grid grid-cols-[20px_58px_minmax(0,1fr)_42px_16px] gap-2 text-[9.5px] uppercase tracking-wider pb-1 sticky top-0"
                      style={{ color: 'var(--text-3)', background: 'var(--ink-0)' }}
                    >
                      <span>#</span>
                      <span>speed</span>
                      <span />
                      <span className="text-right" title="Time to first byte of the latest request">
                        ttfb
                      </span>
                      <span className="text-right" title="Retries">
                        rt
                      </span>
                    </div>
                    {selected.segments.map((s) => {
                      const total = s.endByte >= s.startByte ? s.endByte - s.startByte + 1 : 0;
                      const sp = s.completed
                        ? 100
                        : total > 0
                          ? Math.min(100, (s.downloadedBytes / total) * 100)
                          : 0;
                      const win = s.netMs + s.diskMs + s.throttleMs;
                      return (
                        <div
                          key={s.index}
                          className="k-segrow"
                          data-done={s.completed}
                          title={s.lastError ? `Last retry: ${s.lastError}` : undefined}
                        >
                          <span className="tc-3">{String(s.index + 1).padStart(2, '0')}</span>
                          <span>{s.completed ? 'done' : formatSpeed(s.speedBps)}</span>
                          <span className="k-segrow__bar">
                            <i className={segmentColor(s)} style={{ width: `${sp}%` }} />
                          </span>
                          <span
                            className={`text-right ${(s.ttfbMs ?? 0) >= 1000 ? 'tc-warn' : 'tc-2'}`}
                          >
                            {s.ttfbMs != null ? `${s.ttfbMs}ms` : '—'}
                          </span>
                          <span
                            className={`text-right ${s.retries > 0 ? 'tc-bad' : 'tc-3'}`}
                            title={
                              !s.completed && win > 0 && s.throttleMs * 2 > win
                                ? 'Mostly waiting on a speed cap'
                                : undefined
                            }
                          >
                            {s.retries}
                          </span>
                        </div>
                      );
                    })}
                  </div>
                </div>
              </div>

              <div className="k-card">
                <dl className="k-kv">
                  <dt>Save to</dt>
                  <dd className="flex items-start justify-between gap-2">
                    <span>{selected.destination}</span>
                    {selected.status === 'completed' && (
                      <span className="k-pill" data-tone={selected.fileExists ? 'good' : 'bad'}>
                        {selected.fileExists ? 'on disk' : 'moved'}
                      </span>
                    )}
                  </dd>
                  {selected.mirrors && selected.mirrors.length > 0 && (
                    <>
                      <dt>Mirrors</dt>
                      <dd>{selected.mirrors.length + 1} active sources</dd>
                    </>
                  )}
                  {selected.matchedRuleId && (
                    <>
                      <dt>Rule</dt>
                      <dd style={{ color: 'var(--acc)' }}>
                        {selected.matchedRuleId}
                        {selected.pipelineNote ? ` · ${selected.pipelineNote}` : ''}
                      </dd>
                    </>
                  )}
                  <dt>SHA-256</dt>
                  <dd
                    className={
                      !selected.sha256
                        ? 'tc-2'
                        : selected.expectedSha256 && selected.sha256 !== selected.expectedSha256
                          ? 'tc-bad'
                          : 'tc-good'
                    }
                  >
                    {selected.sha256
                      ? selected.expectedSha256 && selected.sha256 !== selected.expectedSha256
                        ? `✗ mismatch · ${selected.sha256}`
                        : selected.expectedSha256
                          ? `✓ verified · ${selected.sha256}`
                          : selected.sha256
                      : selected.kind === 'http'
                        ? 'pending…'
                        : 'n/a'}
                  </dd>
                  {selected.expectedSha256 && !selected.sha256 && (
                    <>
                      <dt>Expected</dt>
                      <dd className="tc-2">{selected.expectedSha256.slice(0, 24)}…</dd>
                    </>
                  )}
                  <dt>Resume</dt>
                  <dd style={{ color: selected.resumable ? 'var(--text-0)' : 'var(--warn)' }}>
                    {selected.resumable ? 'segmented' : 'restart only'}
                  </dd>
                </dl>
                {selected.error && (
                  <div className="mt-2 text-[11px] font-mono" style={{ color: 'var(--bad)' }}>
                    {selected.error}
                  </div>
                )}

                {selected.status === 'completed' && (
                  <div className="flex gap-2 mt-3">
                    <button
                      onClick={() => openDownloadedFile(selected.destination)}
                      className="k-btn k-btn--accent flex-1 justify-center"
                    >
                      Open file
                    </button>
                    <button
                      onClick={() => revealFile(selected.destination)}
                      className="k-btn flex-1 justify-center"
                    >
                      Reveal folder
                    </button>
                  </div>
                )}

                {(selected.status === 'failed' || selected.status === 'paused') && (
                  <div className="mt-3 pt-3 space-y-2" style={{ borderTop: '1px solid var(--line)' }}>
                    <div className="text-[11px] tc-warn" style={{ letterSpacing: 0 }}>
                      Link expired — paste a fresh URL to resume.
                    </div>
                    <div className="flex gap-1.5">
                      <input
                        value={refreshUrlInput}
                        onChange={(e) => setRefreshUrlInput(e.target.value)}
                        placeholder="https://fresh-signed-url..."
                        className="k-field flex-1"
                      />
                      <button
                        onClick={() => handleRefreshUrl(selected.id)}
                        className="k-btn shrink-0"
                        data-tone="warn"
                      >
                        Resume
                      </button>
                    </div>
                  </div>
                )}
              </div>
            </>
          )}
        </aside>
      </div>
      </>
      )}

      <div className="pu-layer" data-theme={dialogTheme}>
      {/* Add: one link, a batch of links, or every file a page links to */}
      {showAdd && (
        <div className="dl-scrim" onMouseDown={(e) => e.target === e.currentTarget && setShowAdd(false)}>
          <section
            className="dl-sheet dl-add"
            role="dialog"
            aria-modal="true"
            aria-label="Add downloads"
            onKeyDown={(e) => {
              if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
                e.preventDefault();
                handleSubmitAdd();
              }
            }}
          >
            <header className="dl-head">
              <Segmented
                role="tablist"
                label="What to add"
                value={addMode}
                onChange={(m) => {
                  setErrorMsg(null);
                  setAddMode(m);
                }}
                options={[
                  { id: 'single', label: 'Link' },
                  { id: 'batch', label: 'Batch', title: 'Many links, or a numbered pattern' },
                  { id: 'grabber', label: 'From a page', title: 'Every file a web page links to' },
                ]}
              />
              <button className="dl-close" onClick={() => setShowAdd(false)} aria-label="Close" title="Close (Esc)">
                <kbd>esc</kbd>
              </button>
            </header>

            <div className="dl-body" key={addMode}>
              {addMode === 'single' ? (
                <>
                  <div className="dl-hero" data-kind={linkKind.id}>
                    <span className="dl-hero__kind" aria-hidden="true">{linkKind.label}</span>
                    <input
                      autoFocus
                      value={newUrl}
                      onChange={(e) => {
                        setNewUrl(e.target.value);
                        setStreamProbe(null);
                        setSelectedFormatId(null);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey) {
                          e.preventDefault();
                          if (looksLikeStream(newUrl) && !streamProbe) handleProbeStream();
                          else handleSubmitAdd();
                        }
                      }}
                      placeholder="Paste a link, a video page or a magnet"
                      aria-label="Link, video page or magnet"
                      spellCheck={false}
                    />
                    {looksLikeStream(newUrl) && !streamProbe ? (
                      <button className="dl-btn" data-size="sm" onClick={handleProbeStream} disabled={probingStream}>
                        {probingStream ? 'Reading…' : 'Get formats'}
                      </button>
                    ) : probing || probingStream ? (
                      <span className="dl-scan" role="status" aria-label="Checking the server" />
                    ) : null}
                  </div>

                  {duplicateTask && (
                    <p className="dl-note" data-tone="warn">
                      Already in your list as <b>{duplicateTask.filename}</b> ({duplicateTask.status}).
                    </p>
                  )}

                  {streamProbe ? (
                    <div className="dl-card">
                      <div className="dl-card__title" title={streamProbe.title}>{streamProbe.title}</div>
                      <div className="dl-card__facts">
                        <span>{streamProbe.host}</span>
                        {streamProbe.durationSecs ? <span>{formatEta(streamProbe.durationSecs)}</span> : null}
                        <span>{streamProbe.formats.length} formats</span>
                      </div>
                      <div className="dl-chips" role="radiogroup" aria-label="Format">
                        {streamProbe.formats.map((fmt: StreamFormat) => (
                          <button
                            key={fmt.formatId}
                            role="radio"
                            aria-checked={selectedFormatId === fmt.formatId}
                            data-on={selectedFormatId === fmt.formatId || undefined}
                            onClick={() => setSelectedFormatId(fmt.formatId)}
                          >
                            {fmt.label}
                            {fmt.filesizeApprox ? <small>{formatBytes(fmt.filesizeApprox)}</small> : null}
                          </button>
                        ))}
                      </div>
                    </div>
                  ) : preflight ? (
                    <div className="dl-card">
                      <div className="dl-card__title" title={preflight.filename}>{preflight.filename}</div>
                      <div className="dl-card__facts">
                        <span>{preflight.host}</span>
                        <span>{preflight.totalBytes ? formatBytes(preflight.totalBytes) : 'size unknown'}</span>
                        {preflight.contentType && <span>{preflight.contentType.split(';')[0]}</span>}
                        <span data-tone={preflight.resumable ? 'good' : 'warn'}>
                          {preflight.resumable ? 'resumable' : 'restarts if interrupted'}
                        </span>
                      </div>
                    </div>
                  ) : null}

                  {(linkKind.id === 'link' || linkKind.id === 'none') && !streamProbe && (
                    <div className="dl-conn">
                      <div className="dl-conn__head">
                        <div>
                          <div className="dl-label">Connections</div>
                          <div className="dl-sub" aria-live="polite">
                            {singlePiece
                              ? 'This server sends the file in one piece, so it uses one connection.'
                              : preflight?.totalBytes
                                ? `${newSegments} pieces of about ${formatBytes(preflight.totalBytes / newSegments)}, fetched at once`
                                : `The file is fetched in ${newSegments} pieces at once`}
                          </div>
                        </div>
                        <Segmented
                          size="sm"
                          label="Connections"
                          value={newSegments}
                          onChange={setNewSegments}
                          options={[4, 8, 16, 32].map((n) => ({ id: n, label: n }))}
                        />
                      </div>
                      <SplitPreview parts={newSegments} single={singlePiece} />
                    </div>
                  )}

                  {fileLink && (
                  <details className="dl-more" open={moreOpen} onToggle={(e) => setMoreOpen(e.currentTarget.open)}>
                    <summary>
                      Mirrors, checksum, route
                      <span className="dl-sub">
                        {[
                          mirrorCount > 0 && `${mirrorCount} mirror${mirrorCount === 1 ? '' : 's'}`,
                          expectedHash.trim() && !hashInvalid && 'checksum set',
                        ]
                          .filter(Boolean)
                          .join(' · ') || 'optional'}
                      </span>
                    </summary>
                    <div className="dl-more__body">
                      <label className="dl-field">
                        <span className="dl-label">
                          Mirrors<span className="dl-sub">other addresses for the same file, one per line</span>
                        </span>
                        <textarea
                          rows={2}
                          value={mirrorsText}
                          onChange={(e) => setMirrorsText(e.target.value)}
                          placeholder="https://mirror.example.com/file.iso"
                          spellCheck={false}
                        />
                      </label>
                      <label className="dl-field">
                        <span className="dl-label">
                          Expected SHA-256<span className="dl-sub">checked when the download finishes</span>
                        </span>
                        <input
                          value={expectedHash}
                          onChange={(e) => setExpectedHash(e.target.value)}
                          placeholder="64 hex characters"
                          spellCheck={false}
                          aria-invalid={hashInvalid || undefined}
                        />
                        {hashInvalid && (
                          <span className="dl-err">
                            A SHA-256 is exactly 64 hex characters; this has {expectedHash.trim().length}.
                          </span>
                        )}
                      </label>
                      <label className="dl-field">
                        <span className="dl-label">
                          Route
                          <span className="dl-sub">
                            Settings uses whatever you saved; Direct ignores it even when one is set
                          </span>
                        </span>
                        <Segmented
                          size="sm"
                          label="Route for this download"
                          value={taskRoute}
                          onChange={setTaskRoute}
                          options={[
                            { id: 'settings', label: 'Settings' },
                            { id: 'direct', label: 'Direct' },
                            { id: 'custom', label: 'Custom' },
                          ]}
                        />
                        {taskRoute === 'custom' && (
                          <input
                            value={taskProxyUrl}
                            onChange={(e) => setTaskProxyUrl(e.target.value)}
                            placeholder="socks5h://host:1080"
                            spellCheck={false}
                          />
                        )}
                      </label>
                    </div>
                  </details>
                  )}
                </>
              ) : addMode === 'batch' ? (
                <>
                  <label className="dl-field">
                    <span className="dl-label">
                      Links or patterns<span className="dl-sub">one per line · [001-120] counts up</span>
                    </span>
                    <textarea
                      autoFocus
                      rows={5}
                      value={batchText}
                      onChange={(e) => handleExpandBatch(e.target.value)}
                      placeholder={'https://cdn.example.com/photos/img_[001-120].jpg\nhttps://example.com/notes.pdf'}
                      spellCheck={false}
                    />
                  </label>
                  <div className="dl-expand" data-empty={batchPreview.length === 0 || undefined}>
                    <div className="dl-expand__head">
                      <span className="dl-count">{batchPreview.length}</span>
                      {batchPreview.length === 1 ? 'link' : 'links'} to queue
                    </div>
                    {batchPreview.length > 0 && (
                      <ol className="dl-expand__list">
                        {batchPreview.slice(0, 5).map((u, k) => (
                          <li key={k} style={{ '--k': k } as CSSProperties}>{u}</li>
                        ))}
                        {batchPreview.length > 5 && <li className="dl-more-count">and {batchPreview.length - 5} more</li>}
                      </ol>
                    )}
                  </div>
                </>
              ) : (
                <>
                  <div className="dl-hero" data-kind="page">
                    <span className="dl-hero__kind" aria-hidden="true">Page</span>
                    <input
                      autoFocus
                      value={grabUrl}
                      onChange={(e) => setGrabUrl(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey) {
                          e.preventDefault();
                          handleGrabPage();
                        }
                      }}
                      placeholder="Address of a page that links to files"
                      aria-label="Page address"
                      spellCheck={false}
                    />
                    <button className="dl-btn" data-size="sm" onClick={handleGrabPage} disabled={grabbing || !grabUrl.trim()}>
                      {grabbing ? 'Scanning…' : 'Scan'}
                    </button>
                  </div>
                  <div className="dl-list" aria-busy={grabbing}>
                    {grabbedLinks.length === 0 ? (
                      <p className="dl-empty">
                        {grabbing ? (
                          <span className="dl-scan" role="status" aria-label="Reading the page" />
                        ) : (
                          'Scan a page to list every file it links to. You choose which ones to queue.'
                        )}
                      </p>
                    ) : (
                      <>
                        <div className="dl-list__head">
                          <span>
                            {selectedGrabUrls.length} of {grabbedLinks.length} selected
                          </span>
                          <button
                            className="dl-link"
                            onClick={() =>
                              setSelectedGrabUrls(
                                selectedGrabUrls.length === grabbedLinks.length ? [] : grabbedLinks.map((l) => l.url)
                              )
                            }
                          >
                            {selectedGrabUrls.length === grabbedLinks.length ? 'Select none' : 'Select all'}
                          </button>
                        </div>
                        <div className="dl-list__rows">
                          {grabbedLinks.map((link, k) => {
                            const checked = selectedGrabUrls.includes(link.url);
                            return (
                              <label key={link.url} className="dl-pick" data-off={!checked || undefined} style={{ '--k': k } as CSSProperties}>
                                <input
                                  type="checkbox"
                                  checked={checked}
                                  onChange={() =>
                                    setSelectedGrabUrls(
                                      checked
                                        ? selectedGrabUrls.filter((u) => u !== link.url)
                                        : [...selectedGrabUrls, link.url]
                                    )
                                  }
                                />
                                <span className="dl-pick__name" title={link.url}>{link.filename}</span>
                                <span className="dl-pick__tag">{link.extension || link.category}</span>
                              </label>
                            );
                          })}
                        </div>
                      </>
                    )}
                  </div>
                </>
              )}

              {errorMsg && (
                <p className="dl-note" data-tone="bad" role="alert">
                  {errorMsg}
                </p>
              )}
            </div>

            <footer className="dl-foot">
              {spaceShort && (
                <p className="dl-space-short" role="status">
                  Needs {formatBytes(preflight!.totalBytes!)} · {formatBytes(shortBy)} more than this volume
                  has free
                </p>
              )}
              <span className="dl-hint" aria-hidden="true">
                <kbd>⌘</kbd>
                <kbd>↵</kbd>
                {addMode === 'single' ? 'download' : 'queue'}
              </span>
              <button className="dl-btn" onClick={() => setShowAdd(false)}>
                Cancel
              </button>
              <button
                className="dl-btn"
                data-primary
                onClick={handleSubmitAdd}
                disabled={
                  addMode === 'batch'
                    ? batchPreview.length === 0
                    : addMode === 'grabber'
                      ? selectedGrabUrls.length === 0
                      : !newUrl.trim() || hashInvalid
                }
              >
                {addMode === 'batch'
                  ? `Queue ${batchPreview.length} ${batchPreview.length === 1 ? 'link' : 'links'}`
                  : addMode === 'grabber'
                    ? `Queue ${selectedGrabUrls.length} selected`
                    : streamProbe
                      ? 'Download video'
                      : spaceShort
                        ? 'Download anyway'
                        : preflight?.totalBytes
                          ? `Download · ${formatBytes(preflight.totalBytes)}`
                          : 'Download'}
              </button>
            </footer>
          </section>
        </div>
      )}

      {/* Settings: queue, speed, active hours, routing rules, feeds */}
      {showSettings && (
        <div className="dl-scrim">
          <section
            className="dl-sheet dl-settings"
            role="dialog"
            aria-modal="true"
            aria-labelledby="st-title"
            onKeyDown={(e) => {
              if ((e.metaKey || e.ctrlKey) && (e.key === 's' || e.key === 'Enter')) {
                e.preventDefault();
                handleSaveSettings();
              }
            }}
          >
            <header className="dl-head">
              <h2 className="dl-title" id="st-title">Settings</h2>
              <button className="dl-close" onClick={() => setShowSettings(false)} aria-label="Close" title="Close (Esc)">
                <kbd>esc</kbd>
              </button>
            </header>

            <div className="dl-body st-body">
              <section className="st-sec" aria-labelledby="st-queue">
                <h3 className="st-h" id="st-queue">Queue</h3>
                <div className="st-row">
                  <div>
                    <div className="dl-label">Downloads at once</div>
                    <div className="dl-sub">The rest wait their turn, oldest first</div>
                  </div>
                  <span className="st-dots" aria-hidden="true">
                    {Array.from({ length: 16 }, (_, k) => (
                      <i key={k} data-on={k < editQueue.maxConcurrentDownloads || undefined} />
                    ))}
                  </span>
                  <Stepper
                    label="Downloads at once"
                    min={1}
                    max={16}
                    value={editQueue.maxConcurrentDownloads}
                    onChange={(v) => setEditQueue({ ...editQueue, maxConcurrentDownloads: v })}
                  />
                </div>
                <div className="st-row">
                  <div>
                    <div className="dl-label">From one site at once</div>
                    <div className="dl-sub">Keeps a single server from being flooded</div>
                  </div>
                  <span className="st-dots" aria-hidden="true">
                    {Array.from({ length: 8 }, (_, k) => (
                      <i key={k} data-on={k < editQueue.maxPerHost || undefined} />
                    ))}
                  </span>
                  <Stepper
                    label="Downloads from one site at once"
                    min={1}
                    max={8}
                    value={editQueue.maxPerHost}
                    onChange={(v) => setEditQueue({ ...editQueue, maxPerHost: v })}
                  />
                </div>
              </section>

              <section className="st-sec" aria-labelledby="st-speed">
                <h3 className="st-h" id="st-speed">Speed</h3>
                <div className="st-row">
                  <div>
                    <label className="dl-label" htmlFor="st-cap">
                      Speed cap
                    </label>
                    <div className="dl-sub">Call Mode can lower it for a while; it comes back after</div>
                  </div>
                  <div className="st-cap" data-invalid={speedCapInvalid || undefined}>
                    <input
                      id="st-cap"
                      value={editSpeedCap}
                      onChange={(e) => setEditSpeedCap(e.target.value)}
                      inputMode="decimal"
                      placeholder="No cap"
                      aria-invalid={speedCapInvalid || undefined}
                    />
                    <span>MB/s</span>
                  </div>
                </div>
                <div className="st-presets" role="group" aria-label="Speed cap presets">
                  {['', '2', '5', '10', '25', '50'].map((v) => (
                    <button
                      key={v || 'none'}
                      type="button"
                      aria-pressed={editSpeedCap.trim() === v}
                      data-on={editSpeedCap.trim() === v || undefined}
                      onClick={() => setEditSpeedCap(v)}
                    >
                      {v ? `${v} MB/s` : 'No cap'}
                    </button>
                  ))}
                </div>
                {speedCapInvalid && <span className="dl-err">Use a number above zero, or leave it empty for no cap.</span>}
              </section>

              <section className="st-sec" aria-labelledby="st-media">
                <h3 className="st-h" id="st-media">Media</h3>
                <div className="st-row">
                  <div>
                    <div className="dl-label">Sign in as</div>
                    <div className="dl-sub">
                      Videos behind a login — Instagram, X, members-only YouTube — need
                      the session from a browser on this machine. Read only when a video
                      needs it.
                    </div>
                    <div className="dl-sub" data-missing={!snapshot.sidecars.ytDlpAvailable || undefined}>
                      yt-dlp:{' '}
                      {snapshot.sidecars.ytDlpAvailable
                        ? snapshot.sidecars.ytDlpPath || 'found'
                        : 'not found — video pages cannot be fetched'}
                      {'  ·  '}
                      ffmpeg: {snapshot.sidecars.ffmpegAvailable ? 'found' : 'not found — no audio merge'}
                    </div>
                  </div>
                  <div className="st-presets" role="group" aria-label="Cookies from browser">
                    {[
                      ['', 'None'],
                      ['chrome', 'Chrome'],
                      ['edge', 'Edge'],
                      ['brave', 'Brave'],
                      ['firefox', 'Firefox'],
                      ['safari', 'Safari'],
                    ].map(([value, label]) => (
                      <button
                        key={value || 'none'}
                        type="button"
                        aria-pressed={editCookieBrowser === value}
                        data-on={editCookieBrowser === value || undefined}
                        onClick={() => setEditCookieBrowser(value)}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </div>
                <div className="st-row">
                  <div>
                    <label className="dl-label" htmlFor="st-playlist">
                      Playlists
                    </label>
                    <div className="dl-sub">
                      A channel or playlist link downloads every video in it, not just the
                      one on screen
                    </div>
                  </div>
                  <label className="st-check">
                    <input
                      id="st-playlist"
                      type="checkbox"
                      checked={editPlaylist}
                      onChange={(e) => setEditPlaylist(e.target.checked)}
                    />
                    Follow the whole list
                  </label>
                </div>
              </section>

              <section className="st-sec" aria-labelledby="st-proxy">
                <h3 className="st-h" id="st-proxy">Network route</h3>
                <div className="st-row">
                  <div>
                    <label className="dl-label" htmlFor="st-proxy-input">
                      Proxy
                    </label>
                    <div className="dl-sub">
                      Empty or “system” follows your OS and environment. Otherwise
                      http://, https://, socks5:// or socks5h://host:port
                    </div>
                  </div>
                  <div className="st-proxy-row">
                    <div className="st-cap st-proxy" data-invalid={proxyInvalid || undefined}>
                      <input
                        id="st-proxy-input"
                        value={editProxy}
                        onChange={(e) => {
                          setEditProxy(e.target.value);
                          setRouteTest(null);
                        }}
                        placeholder="system"
                        spellCheck={false}
                        autoComplete="off"
                        aria-invalid={proxyInvalid || undefined}
                      />
                    </div>
                    <button
                      type="button"
                      className="st-route-test"
                      onClick={handleTestRoute}
                      disabled={routeTesting || proxyInvalid}
                      title="Send one real request through this route and report what happened"
                    >
                      {routeTesting ? 'Testing…' : 'Test'}
                    </button>
                  </div>
                </div>
                {proxyInvalid && (
                  <span className="dl-err">
                    Use system, or a full URL such as http://proxy.corp:8080 — anything else
                    would be ignored by the engine.
                  </span>
                )}
                {routeTest && (
                  <div className="st-route-result" data-ok={routeTest.ok || undefined} role="status">
                    {routeTest.ok ? (
                      <>
                        <b>Works</b> — HTTP {routeTest.status ?? '200'} in {routeTest.ms} ms
                        <span className="st-route-where">
                          {' '}
                          from {routeTest.via}, through {routeTest.target.replace(/^https?:\/\//, '')}
                        </span>
                      </>
                    ) : (
                      <>
                        <b>Failed</b> after {routeTest.ms} ms
                        <span className="st-route-where"> — {routeTest.error}</span>
                      </>
                    )}
                  </div>
                )}
                <div className="dl-sub st-proxy-note">
                  {torrentProxyNote(editProxy, detectedProxy)}
                </div>
              </section>

              <section className="st-sec" aria-labelledby="st-hours">
                <div className="st-h-row">
                  <h3 className="st-h" id="st-hours">Active hours</h3>
                  <button
                    type="button"
                    className="st-any"
                    aria-pressed={editQueue.scheduleStartHour === null && editQueue.scheduleEndHour === null}
                    onClick={() =>
                      setEditQueue({
                        ...editQueue,
                        ...(editQueue.scheduleStartHour === null && editQueue.scheduleEndHour === null
                          ? { scheduleStartHour: 1, scheduleEndHour: 7 }
                          : { scheduleStartHour: null, scheduleEndHour: null }),
                      })
                    }
                  >
                    Any time
                  </button>
                </div>
                <p className="dl-sub st-p">
                  Queued downloads only start inside these hours; running ones keep going. Drag across the day to choose.
                </p>
                <HourStrip
                  start={editQueue.scheduleStartHour}
                  end={editQueue.scheduleEndHour}
                  invalid={scheduleInvalid}
                  onChange={(start, end) => setEditQueue({ ...editQueue, scheduleStartHour: start, scheduleEndHour: end })}
                />
                <div className="st-hours-pick">
                  {(['scheduleStartHour', 'scheduleEndHour'] as const).map((key, i) => (
                    <label key={key} className="st-hour">
                      <span>{i === 0 ? 'From' : 'Until'}</span>
                      <select
                        aria-label={i === 0 ? 'Start hour' : 'End hour'}
                        value={editQueue[key] ?? ''}
                        onChange={(e) =>
                          setEditQueue({ ...editQueue, [key]: e.target.value === '' ? null : Number(e.target.value) })
                        }
                        aria-invalid={scheduleInvalid || undefined}
                      >
                        <option value="">any</option>
                        {HOURS.map((h) => (
                          <option key={h} value={h}>
                            {String(h).padStart(2, '0')}:00
                          </option>
                        ))}
                      </select>
                    </label>
                  ))}
                  <span className="dl-sub st-span">
                    {editQueue.scheduleStartHour === null || editQueue.scheduleEndHour === null
                      ? 'Around the clock'
                      : `${(editQueue.scheduleEndHour - editQueue.scheduleStartHour + 24) % 24 || 24} hours a day`}
                  </span>
                </div>
                {scheduleInvalid && (
                  <span className="dl-err">Set both hours, and make them different, or choose Any time.</span>
                )}
              </section>

              <section className="st-sec" aria-labelledby="st-rules">
                <div className="st-h-row">
                  <h3 className="st-h" id="st-rules">Routing rules</h3>
                  <button
                    className="dl-btn"
                    data-size="sm"
                    onClick={() => setEditRules([...editRules, newRule(editRules[0]?.destinationDir ?? '')])}
                  >
                    + Add rule
                  </button>
                </div>
                <p className="dl-sub st-p">Send files to folders by type or by site, and run a command when they finish.</p>
                {editRules.length === 0 && <p className="st-empty">No rules yet. Everything goes to the default folder.</p>}
                {editRules.map((rule, idx) => {
                  const update = (patch: Partial<RoutingRule>) => {
                    const next = [...editRules];
                    next[idx] = { ...rule, ...patch };
                    setEditRules(next);
                  };
                  const problems = ruleProblems(rule);
                  return (
                    <div key={rule.id} className="st-rule" data-off={!rule.enabled || undefined} data-bad={problems.length > 0 || undefined}>
                      <div className="st-rule__head">
                        <Switch checked={rule.enabled} onChange={(v) => update({ enabled: v })} label={`Rule ${rule.name} on`} />
                        <input
                          className="st-rule__name"
                          value={rule.name}
                          onChange={(e) => update({ name: e.target.value })}
                          aria-label="Rule name"
                        />
                        <button
                          className="dl-btn"
                          data-icon
                          onClick={() => setEditRules(editRules.filter((r) => r.id !== rule.id))}
                          aria-label={`Delete rule ${rule.name}`}
                          title="Delete rule (nothing is saved until you click Save)"
                        >
                          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
                            <path d="M6 6l12 12M18 6 6 18" />
                          </svg>
                        </button>
                      </div>
                      <div className="st-grid">
                        <label className="dl-field">
                          <span className="dl-sub">File types</span>
                          <input
                            defaultValue={rule.extensions.join(', ')}
                            onBlur={(e) =>
                              update({
                                extensions: e.target.value
                                  .split(/[\s,]+/)
                                  .map((x) => x.trim().replace(/^\./, '').toLowerCase())
                                  .filter(Boolean),
                              })
                            }
                            placeholder="zip, iso, mp4"
                          />
                        </label>
                        <label className="dl-field">
                          <span className="dl-sub">Link contains (optional)</span>
                          <input
                            value={rule.domainContains ?? ''}
                            onChange={(e) => update({ domainContains: e.target.value || null })}
                            placeholder="github.com"
                          />
                        </label>
                        <label className="dl-field st-wide">
                          <span className="dl-sub">Save to</span>
                          <input
                            value={rule.destinationDir}
                            onChange={(e) => update({ destinationDir: e.target.value })}
                            placeholder="/Users/you/Downloads/Archives"
                            spellCheck={false}
                          />
                        </label>
                        <label className="dl-field st-wide">
                          <span className="dl-sub">
                            Run after download (optional). The file is in <code>$KESTREM_FILE</code>, its hash in{' '}
                            <code>$KESTREM_SHA256</code>
                          </span>
                          <input
                            value={rule.postCommand ?? ''}
                            onChange={(e) => update({ postCommand: e.target.value || null })}
                            placeholder='clamscan "$KESTREM_FILE"'
                            spellCheck={false}
                          />
                        </label>
                      </div>
                      <div className="st-checks">
                        <label>
                          <input
                            type="checkbox"
                            checked={rule.autoExtract}
                            onChange={(e) =>
                              update({ autoExtract: e.target.checked, trashArchive: e.target.checked ? rule.trashArchive : false })
                            }
                          />
                          Extract archives
                        </label>
                        <label data-off={!rule.autoExtract || undefined}>
                          <input
                            type="checkbox"
                            title="Deletes the archive permanently after a successful extraction (it does not go to the Trash)"
                            disabled={!rule.autoExtract}
                            checked={rule.trashArchive}
                            onChange={(e) => update({ trashArchive: e.target.checked })}
                          />
                          then delete the archive
                        </label>
                      </div>
                      {problems.length > 0 && <span className="dl-err">This rule {problems.join(' · ')}.</span>}
                    </div>
                  );
                })}
              </section>

              <section className="st-sec" aria-labelledby="st-feeds">
                <div className="st-h-row">
                  <h3 className="st-h" id="st-feeds">RSS feeds</h3>
                  <button
                    className="dl-btn"
                    data-size="sm"
                    onClick={() =>
                      invoke('poll_rss_feeds')
                        .then((n) => notify('info', `Checked feeds: ${n} new item${n === 1 ? '' : 's'}`))
                        .catch((e) => fail('Checking feeds', e))
                    }
                  >
                    Check now
                  </button>
                </div>
                <p className="dl-sub st-p">New items that match the keyword are queued, every 15 minutes.</p>
                <div className="st-feed-add">
                  <input
                    value={newFeedUrl}
                    onChange={(e) => setNewFeedUrl(e.target.value)}
                    onKeyDown={(e) => e.key === 'Enter' && handleAddRssFeed()}
                    placeholder="https://example.com/feed.xml"
                    aria-label="Feed address"
                    spellCheck={false}
                  />
                  <input
                    value={newFeedFilter}
                    onChange={(e) => setNewFeedFilter(e.target.value)}
                    onKeyDown={(e) => e.key === 'Enter' && handleAddRssFeed()}
                    placeholder="Keyword (optional)"
                    aria-label="Only items containing"
                  />
                  <button className="dl-btn" data-size="sm" onClick={handleAddRssFeed} disabled={!newFeedUrl.trim()}>
                    Add
                  </button>
                </div>
                {editFeeds.map((feed, idx) => (
                  <div key={feed.id} className="st-feed" data-off={!feed.enabled || undefined}>
                    <Switch
                      checked={feed.enabled}
                      label={`Feed ${feed.url} on`}
                      onChange={(v) => {
                        const next = [...editFeeds];
                        next[idx] = { ...feed, enabled: v };
                        setEditFeeds(next);
                      }}
                    />
                    <div className="st-feed__text">
                      <span title={feed.url}>{feed.url}</span>
                      {feed.filterContains && <small>only “{feed.filterContains}”</small>}
                    </div>
                    <button
                      className="dl-btn"
                      data-icon
                      onClick={() => setEditFeeds(editFeeds.filter((f) => f.id !== feed.id))}
                      aria-label={`Remove feed ${feed.url}`}
                    >
                      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
                        <path d="M6 6l12 12M18 6 6 18" />
                      </svg>
                    </button>
                  </div>
                ))}
              </section>
            </div>

            <footer className="dl-foot">
              {settingsDirty ? (
                <span className="dl-dirty">Unsaved changes</span>
              ) : (
                <span className="dl-hint" aria-hidden="true">
                  <kbd>⌘</kbd>
                  <kbd>S</kbd>
                  save
                </span>
              )}
              <button className="dl-btn" onClick={() => setShowSettings(false)}>
                Cancel
              </button>
              <button className="dl-btn" data-primary onClick={handleSaveSettings}>
                Save
              </button>
            </footer>
          </section>
        </div>
      )}

      {/* A link on the clipboard: offer it, don't take it */}
      {clipboardToastUrl && (
        <div className="tt tt--clip" role="status">
          <span className="tt__dot" aria-hidden="true" />
          <div className="tt__body">
            <b>Link on your clipboard</b>
            <span className="tt__mono" title={clipboardToastUrl}>{clipboardToastUrl}</span>
          </div>
          <div className="tt__acts">
            <button className="dl-btn" data-size="sm" onClick={() => setClipboardToastUrl(null)}>
              Dismiss
            </button>
            <button
              className="dl-btn"
              data-size="sm"
              data-primary
              onClick={() => {
                openAdd(clipboardToastUrl);
                setClipboardToastUrl(null);
              }}
            >
              Download
            </button>
          </div>
        </div>
      )}
      {/* Status and failures: one channel. A thin line drains while it stays. */}
      {toast && (
        <div
          key={toast.id}
          className="tt"
          data-tone={toast.tone}
          role={toast.tone === 'error' ? 'alert' : 'status'}
          style={{ '--tt-ms': `${toast.ms}ms` } as CSSProperties}
        >
          <span className="tt__dot" aria-hidden="true" />
          <span className="tt__text">{toast.text}</span>
          {toastAction && (
            <button
              className="tt__act"
              onClick={() => {
                toastAction.run();
                setToast(null);
                setToastAction(null);
              }}
            >
              {toastAction.label}
            </button>
          )}
          <button
            className="tt__x"
            onClick={() => {
              setToast(null);
              setToastAction(null);
            }}
            aria-label="Dismiss"
          >
            <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true">
              <path d="M6 6l12 12M18 6 6 18" />
            </svg>
          </button>
          <span className="tt__time" aria-hidden="true" />
        </div>
      )}

      {showPalette && (
        <div className="dl-scrim" data-top onMouseDown={(e) => e.target === e.currentTarget && setShowPalette(false)}>
          <section className="dl-sheet pl-sheet" role="dialog" aria-modal="true" aria-label="Command palette">
            <div className="pl-field">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
                <circle cx="11" cy="11" r="7" />
                <path d="m20 20-3.5-3.5" />
              </svg>
              <input
                autoFocus
                className="pl-input"
                role="combobox"
                aria-expanded="true"
                aria-controls="pl-list"
                aria-activedescendant={paletteFlat.length ? `pl-${paletteCursor}` : undefined}
                value={paletteQuery}
                onChange={(e) => {
                  setPaletteQuery(e.target.value);
                  setPaletteCursor(0);
                }}
                onKeyDown={(e) => {
                  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                    e.preventDefault();
                    const n = paletteFlat.length;
                    if (n) setPaletteCursor((c) => (c + (e.key === 'ArrowDown' ? 1 : -1) + n) % n);
                  } else if (e.key === 'Enter') {
                    e.preventDefault();
                    paletteFlat[paletteCursor]?.run();
                  }
                }}
                placeholder="Search downloads, or type a command"
                aria-label="Search downloads, or type a command"
                spellCheck={false}
              />
              <kbd>esc</kbd>
            </div>
            <div className="pl-list" id="pl-list" role="listbox" aria-label="Results">
              {paletteFlat.length === 0 && <p className="dl-empty">Nothing matches “{paletteQuery.trim()}”.</p>}
              {paletteFlat.map((item, k) => (
                <div key={item.key}>
                  {(k === 0 || paletteFlat[k - 1].group !== item.group) && <div className="pl-group">{item.group}</div>}
                  <div
                    id={`pl-${k}`}
                    role="option"
                    aria-selected={k === paletteCursor}
                    className="pl-item"
                    data-on={k === paletteCursor || undefined}
                    onMouseMove={() => k !== paletteCursor && setPaletteCursor(k)}
                    onClick={item.run}
                  >
                    {item.task ? (
                      <>
                        <span className="pl-dot" data-s={item.task.status} aria-hidden="true" />
                        <span className="pl-main">
                          <span className="pl-name">{item.task.filename}</span>
                          <span className="pl-meta">
                            {item.task.host} · {formatBytes(item.task.totalBytes ?? item.task.downloadedBytes)}
                          </span>
                          {item.task.status !== 'completed' && (
                            <span className="pl-bar" aria-hidden="true">
                              <i style={{ width: `${progressPct(item.task)}%` }} />
                            </span>
                          )}
                        </span>
                        <span className="pl-side">
                          {item.task.status === 'active'
                            ? formatSpeed(item.task.speedBps)
                            : item.task.status === 'completed'
                              ? 'Done'
                              : item.task.status === 'queued'
                                ? 'Waiting'
                                : item.task.status[0].toUpperCase() + item.task.status.slice(1)}
                        </span>
                      </>
                    ) : (
                      <>
                        <span className="pl-glyph" aria-hidden="true">{item.glyph}</span>
                        <span className="pl-main">
                          <span className="pl-name">{item.label}</span>
                        </span>
                        {item.hint && <kbd>{item.hint}</kbd>}
                      </>
                    )}
                  </div>
                </div>
              ))}
            </div>
            <footer className="pl-foot" aria-hidden="true">
              <span><kbd>↑</kbd><kbd>↓</kbd> move</span>
              <span><kbd>↵</kbd> {paletteFlat[paletteCursor]?.task ? 'select' : 'run'}</span>
              <span className="pl-count">{snapshot.downloads.length} downloads</span>
            </footer>
          </section>
        </div>
      )}
      </div>
    </div>
  );
}
