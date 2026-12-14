import { useEffect, useMemo, useRef, useState } from 'react';
import MainView, { type Theme } from './MainView';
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
  DownloadStatus,
  DownloadTask,
  GrabbedLink,
  QueueConfig,
  RoutingRule,
  RssFeed,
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
  speedCap: { label: 'Your speed cap', tone: 'text-amber-400 border-amber-400/50' },
  callMode: { label: 'Call Mode', tone: 'text-amber-400 border-amber-400/50' },
  disk: { label: 'Disk', tone: 'text-rose-400 border-rose-400/50' },
  serverPushback: { label: 'Server errors', tone: 'text-rose-400 border-rose-400/50' },
  singleConnection: { label: 'No range support', tone: 'text-amber-400 border-amber-400/50' },
  perConnectionCap: { label: 'Per-connection cap', tone: 'text-amber-400 border-amber-400/50' },
  slowServer: { label: 'Slow server', tone: 'text-amber-400 border-amber-400/50' },
  network: { label: 'Your connection', tone: 'text-emerald-400 border-emerald-400/50' },
  measuring: { label: 'Measuring', tone: 'text-zinc-400 border-zinc-700' },
};

function segmentColor(s: { completed: boolean; stolen: boolean; retries: number }): string {
  if (s.completed) return 'bg-emerald-400';
  if (s.retries > 0) return 'bg-rose-400';
  if (s.stolen) return 'bg-amber-400';
  return 'bg-cyan-400';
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
  const [watchClipboard, setWatchClipboard] = useState(false);
  const [clipboardToastUrl, setClipboardToastUrl] = useState<string | null>(null);
  const lastClipRef = useRef<string>('');
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);

  // Single error channel: nothing in this app fails silently
  const [toast, setToast] = useState<{ tone: 'error' | 'info'; text: string } | null>(null);
  const toastTimer = useRef<number | undefined>(undefined);
  const [toastAction, setToastAction] = useState<{ label: string; run: () => void } | null>(null);

  // Removal is deferred so it can be undone: id -> pending timer + whether it was running
  const [pendingRemovals, setPendingRemovals] = useState<Record<string, boolean>>({});
  const removalTimers = useRef<Record<string, number>>({});

  // Pre-flight probe — know size / resumability / type before queueing
  const [preflight, setPreflight] = useState<UrlProbeResult | null>(null);
  const [probing, setProbing] = useState(false);
  const [expectedHash, setExpectedHash] = useState('');

  // Rules, Queue & RSS modal state
  const [showSettings, setShowSettings] = useState(false);
  const [editRules, setEditRules] = useState<RoutingRule[]>([]);
  const [editQueue, setEditQueue] = useState<QueueConfig>(EMPTY_SNAPSHOT.queueConfig);
  const [editFeeds, setEditFeeds] = useState<RssFeed[]>([]);
  const [editSpeedCap, setEditSpeedCap] = useState('');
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
    const maxVal = Math.max(1, ...history) * 1.08;
    const step = w / (history.length - 1);
    const stroke = snapshot.callMode ? '#f5b14c' : '#38e1d0';

    // Baseline grid: four hairlines, no labels — enough to read the shape of a burst.
    ctx.strokeStyle = 'rgba(255,255,255,0.05)';
    ctx.lineWidth = 1;
    for (let i = 1; i < 3; i += 1) {
      const y = Math.round(top + ((h - top - bottom) / 3) * i) + 0.5;
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(w, y);
      ctx.stroke();
    }

    const point = (v: number, i: number): [number, number] => [
      i * step,
      h - bottom - (v / maxVal) * (h - top - bottom),
    ];

    // Filled area under the curve, fading to nothing at the baseline.
    const fill = ctx.createLinearGradient(0, 0, 0, h);
    fill.addColorStop(0, snapshot.callMode ? 'rgba(245,177,76,0.28)' : 'rgba(56,225,208,0.26)');
    fill.addColorStop(1, 'rgba(56,225,208,0)');
    ctx.beginPath();
    ctx.moveTo(0, h);
    history.forEach((v, i) => {
      const [x, y] = point(v, i);
      ctx.lineTo(x, y);
    });
    ctx.lineTo(w, h);
    ctx.closePath();
    ctx.fillStyle = fill;
    ctx.fill();

    // The line itself.
    ctx.beginPath();
    history.forEach((v, i) => {
      const [x, y] = point(v, i);
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    });
    ctx.strokeStyle = stroke;
    ctx.lineWidth = 1.75;
    ctx.lineJoin = 'round';
    ctx.shadowColor = stroke;
    ctx.shadowBlur = 8;
    ctx.stroke();
    ctx.shadowBlur = 0;

    // Leading edge: a dot on the newest sample, so the graph reads as live.
    const [lx, ly] = point(history[history.length - 1], history.length - 1);
    ctx.beginPath();
    ctx.arc(lx - 1, ly, 2.4, 0, Math.PI * 2);
    ctx.fillStyle = stroke;
    ctx.fill();
  }, [history, snapshot.callMode]);

  function notify(
    tone: 'error' | 'info',
    text: string,
    action?: { label: string; run: () => void },
    durationMs?: number
  ) {
    setToast({ tone, text });
    setToastAction(action ?? null);
    if (toastTimer.current) window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(
      () => {
        setToast(null);
        setToastAction(null);
      },
      durationMs ?? (tone === 'error' ? 7000 : 3500)
    );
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
  const dialogTheme: Theme = view === 'main' ? theme : 'dark';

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
        const mirrors = mirrorsText
          .split('\n')
          .map((s) => s.trim())
          .filter((s) => s.startsWith('http://') || s.startsWith('https://'));
        const task = await invoke<DownloadTask>('add_download', {
          req: {
            url: newUrl.trim(),
            mirrors,
            segments: newSegments,
            destinationDir: null,
            filename: streamProbe ? `${streamProbe.title}.mp4` : null,
            formatId: selectedFormatId ?? null,
            expectedSha256: expectedHash.trim() ? expectedHash.trim().toLowerCase() : null,
            stream: false,
            headers: {},
          },
        });
        setSelectedId(task.id);
        setNewUrl('');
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
    setShowSettings(true);
  }

  const speedCapInvalid =
    editSpeedCap.trim() !== '' && !(Number(editSpeedCap) > 0 && Number.isFinite(Number(editSpeedCap)));
  const scheduleInvalid =
    (editQueue.scheduleStartHour === null) !== (editQueue.scheduleEndHour === null) ||
    (editQueue.scheduleStartHour !== null && editQueue.scheduleStartHour === editQueue.scheduleEndHour);
  const invalidRules = editRules.filter((r) => ruleProblems(r).length > 0);

  async function handleSaveSettings() {
    if (speedCapInvalid || scheduleInvalid || invalidRules.length > 0) {
      notify('error', 'Fix the highlighted fields before saving.');
      return;
    }
    const failures: string[] = [];
    const capBps = editSpeedCap.trim() ? Math.round(Number(editSpeedCap) * MIB) : null;
    await invoke('set_speed_limit', { bps: capBps }).catch((e) =>
      failures.push(`speed limit (${String(e)})`)
    );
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
      if ((e.key === 'h' || e.key === 'H') && !e.shiftKey) {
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

  return (
    <div
      onDragOver={(e) => {
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={handleDrop}
      className="k-app"
    >
      {dragging && (
        <div className="pu-layer" data-theme={dialogTheme}>
        <div className="fixed inset-0 bg-zinc-950/85 border-2 border-dashed border-cyan-400 z-50 flex items-center justify-center pointer-events-none">
          <div className="font-mono text-sm text-cyan-300 bg-zinc-900 px-6 py-4 rounded-lg border border-cyan-400/50">
            Drop a link, magnet or list of links to download it
          </div>
        </div>
        </div>
      )}
      {view === 'main' ? (
        <MainView
          snapshot={snapshot}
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
          <img src="/kestrel-icon.png" alt="KestremDM" />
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
            className="shrink-0 text-zinc-500"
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
          <kbd onClick={() => { setPaletteQuery(''); setShowPalette(true); }}>⌘K</kbd>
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
            ← MAIN VIEW
          </button>
          <button onClick={openSettings} className="k-btn">
            RULES &amp; QUEUE
          </button>
          {snapshot.speedLimitBps !== null && (
            <button
              onClick={openSettings}
              title={`Bandwidth capped at ${formatSpeed(snapshot.speedLimitBps)} — click to change`}
              className="k-btn"
              data-tone="warn"
            >
              <span className="k-dot" style={{ opacity: 0.8 }} />
              CAP {formatSpeed(snapshot.speedLimitBps)}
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
            CALL · {callModeLabel}
            {snapshot.detectedCallApp ? ` (${snapshot.detectedCallApp})` : ''}
          </button>
          {anyActive || !anyPaused ? (
            <button
              onClick={() => pauseAll().then(() => anyActive && notify('info', 'All downloads paused'))}
              className="k-btn"
              title="Pause every download (⇧Space)"
            >
              ❚❚ PAUSE ALL
            </button>
          ) : (
            <button onClick={resumeAll} className="k-btn" data-on="true" title="Resume every paused download (⇧Space)">
              ▶ RESUME ALL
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
          >
            + Add download
          </button>
        </div>
      </header>

      {/* Telemetry strip */}
      <section className="k-stats">
        <div className="k-stat">
          <div className="k-stat__k">Downstream</div>
          <div className="k-stat__v" data-tone="acc">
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
          <div className="k-stat__v" data-tone="good">
            {snapshot.activeDownloads}<small>/ {snapshot.queueConfig.maxConcurrentDownloads}</small>
          </div>
        </div>
        <div className="k-chart">
          <span className="k-chart__tag">Downstream · last 60 s</span>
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
                  <span className="k-filter__dot" style={{ color: entry.tone }} />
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
            {library.bytes > 0 && (
              <div
                className="k-strip"
                role="img"
                aria-label={library.stats.map((k) => `${k.label} ${formatBytes(k.bytes)}`).join(', ')}
              >
                {library.stats.map((k) => (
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
              {KINDS.filter((k) => library.stats.some((s) => s.id === k.id)).map((k) => {
                const st = library.stats.find((s) => s.id === k.id)!;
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
                    <span className="k-filter__dot" />
                    <span className="k-filter__name">{k.label}</span>
                    <span className="k-filter__size">{formatBytes(st.bytes)}</span>
                  </button>
                );
              })}
            </nav>
          </div>

          <div className="k-health">
            <div className="k-health__row" title="Queued downloads start oldest first, inside the active hours">
              <span>SCHEDULER</span>
              <span
                className="k-health__val"
                data-tone={queueHeld || !schedule.open ? 'warn' : 'good'}
              >
                <span className="k-dot" />
                {queueHeld ? 'held' : schedule.open ? 'open' : `opens ${String(schedule.start).padStart(2, '0')}:00`}
              </span>
            </div>
            <div className="k-health__row">
              <span>WAITING</span>
              <span className="k-health__val">
                {waitingCount} · {snapshot.queueConfig.maxConcurrentDownloads} at once
              </span>
            </div>
            <div className="k-health__row">
              <span>HOURS</span>
              <span className="k-health__val">
                {snapshot.queueConfig.scheduleStartHour === null || snapshot.queueConfig.scheduleEndHour === null
                  ? 'any time'
                  : `${String(snapshot.queueConfig.scheduleStartHour).padStart(2, '0')}–${String(snapshot.queueConfig.scheduleEndHour).padStart(2, '0')}`}
              </span>
            </div>
            <button
              onClick={() => setQueueHeld(!queueHeld)}
              className="k-btn w-full justify-center"
              data-tone={queueHeld ? 'warn' : undefined}
              role="switch"
              aria-checked={queueHeld}
              title={queueHeld ? 'Release the queue: waiting downloads start (H)' : 'Hold the queue: nothing new starts; running downloads carry on (H)'}
            >
              <span className="k-dot" style={{ opacity: queueHeld ? 1 : 0.25 }} />
              {queueHeld ? 'Queue held · release' : 'Hold queue'}
            </button>
            {finishedCount > 0 && (
              <button
                onClick={clearFinished}
                className="k-btn k-btn--dashed w-full justify-center"
                title="Takes them off the list. The files stay on disk."
              >
                Clear {finishedCount} finished
              </button>
            )}
            <div className="k-health__sep" />
            <div className="k-health__row">
              <span>WORK-STEAL</span>
              <span className="k-health__val" data-tone={stolenCount > 0 ? 'warn' : undefined}>
                <span className="k-dot" style={{ opacity: stolenCount > 0 ? 1 : 0.2 }} />
                {stolenCount > 0 ? `${stolenCount} stolen` : 'idle'}
              </span>
            </div>
            <div className="k-health__row">
              <span>YT-DLP</span>
              <span
                className="k-health__val"
                data-tone={snapshot.sidecars.ytDlpAvailable ? 'good' : undefined}
              >
                <span className="k-dot" style={{ opacity: snapshot.sidecars.ytDlpAvailable ? 1 : 0.2 }} />
                {snapshot.sidecars.ytDlpAvailable ? 'ready' : 'missing'}
              </span>
            </div>
            <div className="k-health__row">
              <span>TORRENT</span>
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
              <span>EXT BRIDGE</span>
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
              className="k-btn mt-1 w-full justify-center"
              data-on={watchClipboard}
            >
              <span className="k-dot" style={{ opacity: watchClipboard ? 1 : 0.25 }} />
              Clip watch: {watchClipboard ? 'on' : 'off'}
            </button>
            {snapshot.bridgeToken && (
              <button onClick={copyBridgeToken} className="k-btn w-full justify-center">
                {copiedToken ? '✓ Token copied' : 'Copy ext token'}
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
                <span>SORT</span>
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
                  {g.rows.length} · {formatBytes(g.rows.reduce((n, d) => n + (d.totalBytes ?? d.downloadedBytes), 0))}
                </span>
              </div>
            )}
            {g.rows.map((d) => {
              const pct = progressPct(d);
              const isFailed = d.status === 'failed';
              return (
                <div
                  key={d.id}
                  onClick={() => setSelectedId(d.id)}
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
                          {d.status === 'active' ? '❚❚' : '▶'}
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
                          ⌕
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

                  {/* One tick per segment, tick width = that segment's progress */}
                  <div className="k-bar" data-live={d.status === 'active'}>
                    {d.segments.map((s) => {
                      const total = s.endByte >= s.startByte ? s.endByte - s.startByte + 1 : 0;
                      const sp = s.completed
                        ? 100
                        : total > 0
                          ? Math.min(100, (s.downloadedBytes / total) * 100)
                          : 0;
                      const state = s.completed
                        ? 'done'
                        : s.retries > 0
                          ? 'retried'
                          : s.stolen
                            ? 'stolen'
                            : 'live';
                      return (
                        <span key={s.index} className="k-bar__seg">
                          <span className="k-bar__fill" data-s={state} style={{ width: `${sp}%` }} />
                        </span>
                      );
                    })}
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
                      {pct.toFixed(1)}%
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
                </div>
              );
            })}
            </div>
            ))
          )}
        </main>

        {/* Transfer inspector */}
        <aside className="k-insp">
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
                        <span className="text-[10.5px] text-zinc-500">
                          host resets above {budget.limit}
                        </span>
                      )}
                    </div>
                  );
                })()}
              </div>

              {(() => {
                const dx = snapshot.diagnoses?.[selected.id];
                if (selected.status !== 'active') return null;
                if (!dx) {
                  return selected.kind !== 'http' ? (
                    <div className="text-[11px] font-mono text-zinc-500">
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
                    <p className="text-[12.5px] leading-snug text-zinc-100 select-text">{dx.headline}</p>
                    {dx.facts.length > 0 && (
                      <p className="text-[10.5px] font-mono text-zinc-500 select-text">
                        {dx.facts.join(' · ')}
                      </p>
                    )}
                    {dx.networkPct + dx.diskPct + dx.throttlePct > 0 && (
                      <div className="space-y-1.5">
                        <div
                          className="flex h-1 rounded-full overflow-hidden bg-white/5"
                          role="img"
                          aria-label={`Time spent: network ${dx.networkPct}%, disk ${dx.diskPct}%, waiting on cap ${dx.throttlePct}%`}
                        >
                          <div className="bg-cyan-400" style={{ width: `${dx.networkPct}%` }} />
                          <div className="bg-rose-400" style={{ width: `${dx.diskPct}%` }} />
                          <div className="bg-amber-400" style={{ width: `${dx.throttlePct}%` }} />
                        </div>
                        <div className="flex gap-3 text-[10px] font-mono text-zinc-500">
                          <span>
                            <span className="text-cyan-400">■</span> network {dx.networkPct}%
                          </span>
                          <span>
                            <span className="text-rose-400">■</span> disk {dx.diskPct}%
                          </span>
                          <span>
                            <span className="text-amber-400">■</span> cap wait {dx.throttlePct}%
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
                  <span className="flex gap-3 text-[9.5px] font-mono text-zinc-500">
                    <span>
                      <span style={{ color: 'var(--good)' }}>■</span> done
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
                    className="k-segmap h-52"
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
                      className="grid grid-cols-[20px_58px_minmax(0,1fr)_42px_16px] gap-2 text-[9.5px] uppercase tracking-wider pb-1 sticky top-0"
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
                          <span className="text-zinc-600">{String(s.index + 1).padStart(2, '0')}</span>
                          <span>{s.completed ? 'done' : formatSpeed(s.speedBps)}</span>
                          <span className="k-segrow__bar">
                            <i className={segmentColor(s)} style={{ width: `${sp}%` }} />
                          </span>
                          <span
                            className={`text-right ${(s.ttfbMs ?? 0) >= 1000 ? 'text-amber-400' : 'text-zinc-500'}`}
                          >
                            {s.ttfbMs != null ? `${s.ttfbMs}ms` : '—'}
                          </span>
                          <span
                            className={`text-right ${s.retries > 0 ? 'text-rose-400' : 'text-zinc-600'}`}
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
                      <dd style={{ color: 'var(--acc)' }}>{selected.mirrors.length + 1} active sources</dd>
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
                        ? 'text-zinc-500'
                        : selected.expectedSha256 && selected.sha256 !== selected.expectedSha256
                          ? 'text-rose-400'
                          : 'text-emerald-400'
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
                      <dd className="text-zinc-500">{selected.expectedSha256.slice(0, 24)}…</dd>
                    </>
                  )}
                  <dt>Resume</dt>
                  <dd style={{ color: selected.resumable ? 'var(--acc)' : 'var(--warn)' }}>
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
                    <div className="text-[10px] font-mono text-amber-400">
                      EXPIRED LINK? PASTE A FRESH URL TO RESUME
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
      {/* Add URL / Batch Modal */}
      {showAdd && (
        <div className="k-scrim"
        style={{ alignItems: 'center' }}>
          <div className="k-sheet" style={{ maxWidth: 560, padding: 16 }}>
            <div className="flex justify-between items-center pb-3" style={{ borderBottom: '1px solid var(--line)' }}>
              <div className="k-tabs">
                <button
                  onClick={() => setAddMode('single')}
                  className="k-tab"
                  data-on={addMode === 'single'}
                >
                  Link or magnet
                </button>
                <button
                  onClick={() => setAddMode('batch')}
                  className="k-tab"
                  data-on={addMode === 'batch'}
                >
                  Batch
                </button>
                <button
                  onClick={() => setAddMode('grabber')}
                  className="k-tab"
                  data-on={addMode === 'grabber'}
                >
                  From a page
                </button>
              </div>
              <button
                onClick={() => setShowAdd(false)}
                className="pu-esc"
                aria-label="Close"
                title="Close (Esc)"
              >
                <kbd>Esc</kbd>
              </button>
            </div>

            {addMode === 'single' ? (
              <>
                <div className="flex gap-2">
                  <input
                    value={newUrl}
                    onChange={(e) => {
                      setNewUrl(e.target.value);
                      setStreamProbe(null);
                      setSelectedFormatId(null);
                    }}
                    placeholder="https://... , YouTube/HLS URL, or magnet:?xt=..."
                    className="flex-1 bg-zinc-950 border border-zinc-800 rounded px-3 py-2 font-mono text-xs focus:outline-none focus:border-cyan-400"
                  />
                  {looksLikeStream(newUrl) && (
                    <button
                      onClick={handleProbeStream}
                      disabled={probingStream}
                      className="px-3 py-2 rounded border border-amber-400/70 text-amber-400 font-mono text-xs hover:bg-amber-400/10 cursor-pointer shrink-0"
                    >
                      {probingStream ? 'Probing…' : 'Get formats'}
                    </button>
                  )}
                </div>

                {duplicateTask && (
                  <div className="border border-amber-400/50 bg-amber-400/10 rounded px-3 py-2 text-xs font-mono text-amber-300">
                    Already in the queue as "{duplicateTask.filename}" (
                    {duplicateTask.status}).
                  </div>
                )}

                {streamProbe ? (
                  <div className="space-y-2 border border-zinc-800 rounded p-3 bg-zinc-950">
                    <div className="text-xs font-medium text-zinc-200 truncate">
                      {streamProbe.title}
                    </div>
                    <div className="text-[11px] font-mono text-zinc-400">Format</div>
                    <div className="flex flex-wrap gap-1.5">
                      {streamProbe.formats.map((fmt: StreamFormat) => (
                        <button
                          key={fmt.formatId}
                          onClick={() => setSelectedFormatId(fmt.formatId)}
                          className={`px-2.5 py-1 rounded border font-mono text-[11px] cursor-pointer transition ${
                            selectedFormatId === fmt.formatId
                              ? 'border-cyan-400 bg-cyan-400/15 text-cyan-300'
                              : 'border-zinc-800 bg-zinc-900 text-zinc-400 hover:border-zinc-600'
                          }`}
                        >
                          {fmt.label}
                        </button>
                      ))}
                    </div>
                  </div>
                ) : (
                  <div className="space-y-2">
                    {probing && !preflight && (
                      <div className="text-[11px] font-mono text-zinc-500">Probing server…</div>
                    )}
                    {preflight && (
                      <div className="border border-zinc-800 rounded p-2.5 bg-zinc-950 font-mono text-[11px] space-y-1">
                        <div className="flex justify-between gap-3">
                          <span className="text-zinc-500 shrink-0">File</span>
                          <span className="text-zinc-200 truncate">{preflight.filename}</span>
                        </div>
                        <div className="flex justify-between gap-3">
                          <span className="text-zinc-500">Size</span>
                          <span className="text-zinc-200 tabular-nums">
                            {preflight.totalBytes ? formatBytes(preflight.totalBytes) : 'unknown'}
                          </span>
                        </div>
                        <div className="flex justify-between gap-3">
                          <span className="text-zinc-500">Resume</span>
                          <span className={preflight.resumable ? 'text-cyan-400' : 'text-amber-400'}>
                            {preflight.resumable ? 'Segmented' : 'Restart only (no range support)'}
                          </span>
                        </div>
                        <div className="flex justify-between gap-3">
                          <span className="text-zinc-500">Type</span>
                          <span className="text-zinc-400 truncate">
                            {preflight.contentType ?? 'unknown'}
                          </span>
                        </div>
                      </div>
                    )}
                    <div className="flex items-center justify-between text-xs font-mono">
                      <span className="text-zinc-400">Connections</span>
                      <select
                        value={newSegments}
                        onChange={(e) => setNewSegments(Number(e.target.value))}
                        className="bg-zinc-950 border border-zinc-800 rounded px-2 py-1"
                      >
                        <option value={4}>4</option>
                        <option value={8}>8</option>
                        <option value={16}>16</option>
                        <option value={32}>32</option>
                      </select>
                    </div>
                    <textarea
                      rows={2}
                      value={mirrorsText}
                      onChange={(e) => setMirrorsText(e.target.value)}
                      placeholder="Mirror links, one per line (optional)"
                      className="w-full bg-zinc-950 border border-zinc-800 rounded p-2 font-mono text-[11px] focus:outline-none focus:border-cyan-400"
                    />
                    <div className="space-y-1">
                      <div className="text-[11px] font-mono text-zinc-400">
                        Expected SHA-256 <span className="text-zinc-600">(optional · verified on completion)</span>
                      </div>
                      <input
                        value={expectedHash}
                        onChange={(e) => setExpectedHash(e.target.value)}
                        placeholder="64 hex characters"
                        spellCheck={false}
                        className={`w-full bg-zinc-950 border rounded px-2 py-1.5 font-mono text-[11px] focus:outline-none ${
                          expectedHash.trim() && !/^[a-fA-F0-9]{64}$/.test(expectedHash.trim())
                            ? 'border-rose-400/70 focus:border-rose-400'
                            : 'border-zinc-800 focus:border-cyan-400'
                        }`}
                      />
                      {expectedHash.trim() && !/^[a-fA-F0-9]{64}$/.test(expectedHash.trim()) && (
                        <div className="text-[11px] font-mono text-rose-400">
                          Not a valid SHA-256 — needs exactly 64 hex characters.
                        </div>
                      )}
                    </div>
                  </div>
                )}
              </>
            ) : addMode === 'batch' ? (
              <div className="space-y-2">
                <textarea
                  rows={4}
                  value={batchText}
                  onChange={(e) => handleExpandBatch(e.target.value)}
                  placeholder="Paste URLs or range patterns, e.g.&#10;https://cdn.example.com/img_[001-010].png"
                  className="w-full bg-zinc-950 border border-zinc-800 rounded p-2.5 font-mono text-xs focus:outline-none focus:border-cyan-400"
                />
                <div className="text-xs font-mono text-zinc-400">
                  Expanded URLs: <span className="text-cyan-400">{batchPreview.length}</span>
                </div>
              </div>
            ) : (
              <div className="space-y-2">
                <div className="flex gap-2">
                  <input
                    value={grabUrl}
                    onChange={(e) => setGrabUrl(e.target.value)}
                    placeholder="https://example.com/downloads-page"
                    className="flex-1 bg-zinc-950 border border-zinc-800 rounded px-3 py-2 font-mono text-xs focus:outline-none focus:border-cyan-400"
                  />
                  <button
                    onClick={handleGrabPage}
                    disabled={grabbing}
                    className="px-3 py-2 rounded border border-cyan-400/70 text-cyan-300 font-mono text-xs hover:bg-cyan-400/10 cursor-pointer shrink-0"
                  >
                    {grabbing ? 'Scanning…' : 'Scan page'}
                  </button>
                </div>
                <div className="max-h-44 overflow-y-auto border border-zinc-800 rounded bg-zinc-950 divide-y divide-zinc-800/70 text-xs font-mono">
                  {grabbedLinks.length === 0 ? (
                    <div className="p-3 text-zinc-500">
                      Paste a page’s address and scan it to list the files it links to.
                    </div>
                  ) : (
                    grabbedLinks.map((link) => {
                      const checked = selectedGrabUrls.includes(link.url);
                      return (
                        <label
                          key={link.url}
                          className="flex items-center justify-between gap-2 px-3 py-1.5 hover:bg-zinc-900 cursor-pointer"
                        >
                          <div className="flex items-center gap-2 min-w-0">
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
                            <span className="truncate text-zinc-200">{link.filename}</span>
                          </div>
                          <span className="text-[10px] text-cyan-400 shrink-0">
                            {link.category}
                          </span>
                        </label>
                      );
                    })
                  )}
                </div>
              </div>
            )}

            {errorMsg && <div className="text-xs font-mono text-rose-400">{errorMsg}</div>}
            <div className="flex justify-end gap-2 pt-1">
              <button
                onClick={() => setShowAdd(false)}
                className="k-btn"
              >
                Cancel
              </button>
              <button
                onClick={handleSubmitAdd}
                className="k-btn k-btn--accent"
              >
                {addMode === 'batch'
                  ? `Queue ${batchPreview.length} links`
                  : addMode === 'grabber'
                    ? `Queue ${selectedGrabUrls.length} selected`
                    : 'Start download'}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Rules & Queue Settings Modal */}
      {showSettings && (
        <div className="k-scrim"
        style={{ alignItems: 'center' }}>
          <div className="k-sheet" style={{ maxWidth: 760, padding: 16, maxHeight: '85vh' }}>
            <div className="flex justify-between items-center pb-3" style={{ borderBottom: '1px solid var(--line)' }}>
              <span className="text-sm font-semibold">Settings</span>
              <button
                onClick={() => setShowSettings(false)}
                className="pu-esc"
                aria-label="Close"
                title="Close (Esc)"
              >
                <kbd>Esc</kbd>
              </button>
            </div>

            <div className="grid grid-cols-2 gap-3 text-xs font-mono border border-zinc-800 rounded p-3 bg-zinc-950">
              <label className="flex justify-between items-center gap-2">
                <span className="text-zinc-400">Downloads at once</span>
                <input
                  type="number"
                  min={1}
                  max={16}
                  value={editQueue.maxConcurrentDownloads}
                  onChange={(e) =>
                    setEditQueue({ ...editQueue, maxConcurrentDownloads: Number(e.target.value) })
                  }
                  className="w-16 bg-zinc-900 border border-zinc-700 rounded px-2 py-1 text-right"
                />
              </label>
              <label className="flex justify-between items-center gap-2">
                <span className="text-zinc-400">Per server</span>
                <input
                  type="number"
                  min={1}
                  max={8}
                  value={editQueue.maxPerHost}
                  onChange={(e) =>
                    setEditQueue({ ...editQueue, maxPerHost: Number(e.target.value) })
                  }
                  className="w-16 bg-zinc-900 border border-zinc-700 rounded px-2 py-1 text-right"
                />
              </label>
              <label className="flex justify-between items-center gap-2">
                <span className="text-zinc-400" title="Leave blank for unlimited. Call Mode can lower it temporarily.">
                  Speed cap (MB/s)
                </span>
                <input
                  value={editSpeedCap}
                  onChange={(e) => setEditSpeedCap(e.target.value)}
                  inputMode="decimal"
                  placeholder="∞"
                  aria-invalid={speedCapInvalid}
                  className={`w-20 bg-zinc-900 border rounded px-2 py-1 text-right ${
                    speedCapInvalid ? 'border-rose-400' : 'border-zinc-700'
                  }`}
                />
              </label>
              <div className="flex justify-between items-center gap-2">
                <span className="text-zinc-400" title="Queued downloads only start inside this window. Active ones keep going.">
                  Active hours
                </span>
                <span className="flex items-center gap-1">
                  {(['scheduleStartHour', 'scheduleEndHour'] as const).map((key, i) => (
                    <span key={key} className="flex items-center gap-1">
                      {i === 1 && <span className="text-zinc-600">→</span>}
                      <select
                        aria-label={i === 0 ? 'Schedule start hour' : 'Schedule end hour'}
                        value={editQueue[key] ?? ''}
                        onChange={(e) =>
                          setEditQueue({
                            ...editQueue,
                            [key]: e.target.value === '' ? null : Number(e.target.value),
                          })
                        }
                        className={`bg-zinc-900 border rounded px-1 py-1 ${
                          scheduleInvalid ? 'border-rose-400' : 'border-zinc-700'
                        }`}
                      >
                        <option value="">any</option>
                        {HOURS.map((h) => (
                          <option key={h} value={h}>
                            {String(h).padStart(2, '0')}:00
                          </option>
                        ))}
                      </select>
                    </span>
                  ))}
                </span>
              </div>
              {scheduleInvalid && (
                <div className="col-span-2 text-rose-400 text-[11px]">
                  Set both hours (and make them different), or set both to “any” to run around the clock.
                </div>
              )}
            </div>

            <div className="space-y-2">
              <div className="flex items-center justify-between">
                <span className="pu-section-title">
                  Routing rules
                </span>
                <button
                  onClick={() =>
                    setEditRules([...editRules, newRule(editRules[0]?.destinationDir ?? '')])
                  }
                  className="px-2 py-0.5 rounded border border-zinc-700 text-[11px] font-mono text-cyan-400 hover:border-cyan-400 cursor-pointer"
                >
                  Add rule
                </button>
              </div>
              {editRules.length === 0 && (
                <div className="text-[11px] font-mono text-zinc-500">
                  No rules. Downloads go to the default folder.
                </div>
              )}
              {editRules.map((rule, idx) => {
                const update = (patch: Partial<RoutingRule>) => {
                  const next = [...editRules];
                  next[idx] = { ...rule, ...patch };
                  setEditRules(next);
                };
                const problems = ruleProblems(rule);
                return (
                  <div
                    key={rule.id}
                    className={`border rounded p-2.5 bg-zinc-950 space-y-2 text-xs font-mono ${
                      problems.length ? 'border-rose-400/60' : 'border-zinc-800'
                    } ${rule.enabled ? '' : 'opacity-60'}`}
                  >
                    <div className="flex items-center gap-2">
                      <input
                        value={rule.name}
                        onChange={(e) => update({ name: e.target.value })}
                        aria-label="Rule name"
                        className="pu-sans flex-1 min-w-0 bg-transparent border-b border-transparent hover:border-zinc-700 focus:border-cyan-400 focus:outline-none text-zinc-200 font-semibold"
                      />
                      <label className="flex items-center gap-1 cursor-pointer text-[11px]">
                        <input
                          type="checkbox"
                          checked={rule.enabled}
                          onChange={(e) => update({ enabled: e.target.checked })}
                        />
                        <span>On</span>
                      </label>
                      <button
                        onClick={() => setEditRules(editRules.filter((r) => r.id !== rule.id))}
                        aria-label={`Delete rule ${rule.name}`}
                        title="Delete rule (nothing is saved until you click Save)"
                        className="ml-2 text-zinc-500 hover:text-rose-400 cursor-pointer"
                      >
                        ✕
                      </button>
                    </div>
                    <div className="grid grid-cols-2 gap-2 text-[11px]">
                      <label className="space-y-0.5">
                        <span className="text-zinc-500">File types</span>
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
                          className="w-full bg-zinc-900 border rounded px-2 py-1 focus:outline-none focus:border-cyan-400 border-zinc-700"
                        />
                      </label>
                      <label className="space-y-0.5">
                        <span className="text-zinc-500">URL contains (optional)</span>
                        <input
                          value={rule.domainContains ?? ''}
                          onChange={(e) => update({ domainContains: e.target.value || null })}
                          placeholder="github.com"
                          className="w-full bg-zinc-900 border rounded px-2 py-1 focus:outline-none focus:border-cyan-400 border-zinc-700"
                        />
                      </label>
                      <label className="space-y-0.5 col-span-2">
                        <span className="text-zinc-500">Save to</span>
                        <input
                          value={rule.destinationDir}
                          onChange={(e) => update({ destinationDir: e.target.value })}
                          placeholder="/Users/you/Downloads/Archives"
                          spellCheck={false}
                          className="w-full bg-zinc-900 border rounded px-2 py-1 focus:outline-none focus:border-cyan-400 border-zinc-700"
                        />
                      </label>
                      <label className="space-y-0.5 col-span-2">
                        <span className="text-zinc-500">
                          Run after download (optional · shell command; the file path is in{' '}
                          <span className="text-zinc-400">$KESTREM_FILE</span>, its hash in{' '}
                          <span className="text-zinc-400">$KESTREM_SHA256</span>)
                        </span>
                        <input
                          value={rule.postCommand ?? ''}
                          onChange={(e) => update({ postCommand: e.target.value || null })}
                          placeholder='e.g. clamscan "$KESTREM_FILE"'
                          spellCheck={false}
                          className="w-full bg-zinc-900 border rounded px-2 py-1 focus:outline-none focus:border-cyan-400 border-zinc-700"
                        />
                      </label>
                    </div>
                    <div className="flex items-center gap-4 text-[11px]">
                      <label className="flex items-center gap-1 cursor-pointer">
                        <input
                          type="checkbox"
                          checked={rule.autoExtract}
                          onChange={(e) =>
                            update({
                              autoExtract: e.target.checked,
                              trashArchive: e.target.checked ? rule.trashArchive : false,
                            })
                          }
                        />
                        <span>Extract archives</span>
                      </label>
                      <label
                        className={`flex items-center gap-1 ${
                          rule.autoExtract ? 'cursor-pointer' : 'opacity-40'
                        }`}
                      >
                        <input
                          type="checkbox"
                          title="Deletes the archive permanently after a successful extraction (it does not go to the Trash)"
                          disabled={!rule.autoExtract}
                          checked={rule.trashArchive}
                          onChange={(e) => update({ trashArchive: e.target.checked })}
                        />
                        <span>…then delete the archive</span>
                      </label>
                    </div>
                    {problems.length > 0 && (
                      <div className="text-[11px] text-rose-400">Rule {problems.join(' · ')}.</div>
                    )}
                  </div>
                );
              })}
            </div>

            <div className="space-y-2 border-t border-zinc-800 pt-3">
              <div className="flex items-center justify-between">
                <span className="pu-section-title">
                  RSS feeds
                </span>
                <button
                  onClick={() =>
                    invoke('poll_rss_feeds')
                      .then((n) => notify('info', `Checked feeds — ${n} new item(s)`))
                      .catch((e) => fail('Checking feeds', e))
                  }
                  className="px-2 py-0.5 rounded border border-zinc-700 text-[11px] font-mono text-cyan-400 hover:border-cyan-400 cursor-pointer"
                >
                  Check now
                </button>
              </div>
              <div className="flex gap-2 text-xs font-mono">
                <input
                  value={newFeedUrl}
                  onChange={(e) => setNewFeedUrl(e.target.value)}
                  placeholder="https://example.com/feed.xml"
                  className="flex-1 bg-zinc-950 border border-zinc-800 rounded px-2.5 py-1.5"
                />
                <input
                  value={newFeedFilter}
                  onChange={(e) => setNewFeedFilter(e.target.value)}
                  placeholder="Keyword"
                  className="w-36 bg-zinc-950 border border-zinc-800 rounded px-2.5 py-1.5"
                />
                <button
                  onClick={handleAddRssFeed}
                  className="px-3 py-1.5 rounded bg-zinc-800 text-cyan-300 hover:bg-zinc-700 cursor-pointer"
                >
                  Add
                </button>
              </div>
              {editFeeds.map((feed, idx) => (
                <div
                  key={feed.id}
                  className="border border-zinc-800 rounded p-2 bg-zinc-950 flex items-center justify-between gap-2 text-xs font-mono"
                >
                  <div className="min-w-0">
                    <div className="text-zinc-200 truncate">{feed.url}</div>
                    {feed.filterContains && (
                      <div className="text-[11px] text-amber-400">Filter: {feed.filterContains}</div>
                    )}
                  </div>
                  <div className="flex items-center gap-2 shrink-0">
                    <input
                      type="checkbox"
                      checked={feed.enabled}
                      onChange={(e) => {
                        const next = [...editFeeds];
                        next[idx] = { ...feed, enabled: e.target.checked };
                        setEditFeeds(next);
                      }}
                    />
                    <button
                      onClick={() => setEditFeeds(editFeeds.filter((f) => f.id !== feed.id))}
                      className="text-zinc-500 hover:text-rose-400 cursor-pointer"
                    >
                      ✕
                    </button>
                  </div>
                </div>
              ))}
            </div>

            <div className="flex justify-end gap-2 pt-1">
              <button
                onClick={() => setShowSettings(false)}
                className="k-btn"
              >
                Cancel
              </button>
              <button
                onClick={handleSaveSettings}
                className="k-btn k-btn--accent"
              >
                Save
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Smart Clipboard Watcher Toast */}
      {clipboardToastUrl && (
        <div className="fixed bottom-4 right-4 bg-zinc-900 border border-zinc-700 rounded-lg p-3 shadow-2xl max-w-sm z-50 font-mono text-xs space-y-2">
          <div className="text-cyan-400 font-semibold">Link on your clipboard</div>
          <div className="text-zinc-300 truncate">{clipboardToastUrl}</div>
          <div className="flex justify-end gap-2">
            <button
              onClick={() => setClipboardToastUrl(null)}
              className="px-2.5 py-1 rounded border border-zinc-700 text-zinc-400 cursor-pointer"
            >
              Dismiss
            </button>
            <button
              onClick={() => {
                setNewUrl(clipboardToastUrl);
                setAddMode('single');
                setShowAdd(true);
                setClipboardToastUrl(null);
              }}
              className="px-2.5 py-1 rounded k-btn k-btn--accent font-semibold cursor-pointer"
            >
              Download
            </button>
          </div>
        </div>
      )}
      {/* Failure / status toast — the single channel for anything that goes wrong */}
      {toast && (
        <div
          className={`fixed bottom-4 left-4 z-[60] max-w-md rounded-lg border px-3 py-2 font-mono text-xs shadow-2xl ${
            toast.tone === 'error'
              ? 'bg-rose-950/95 border-rose-400/60 text-rose-100'
              : 'bg-zinc-900 border-zinc-700 text-zinc-100'
          }`}
        >
          <div className="flex items-start gap-3">
            <span className="flex-1 whitespace-pre-wrap break-words select-text">{toast.text}</span>
            {toastAction && (
              <button
                onClick={() => {
                  toastAction.run();
                  setToast(null);
                  setToastAction(null);
                }}
                className="shrink-0 px-2 rounded border border-cyan-400/70 text-cyan-300 hover:bg-cyan-400/10 cursor-pointer focus-visible:outline focus-visible:outline-2 focus-visible:outline-cyan-400"
              >
                {toastAction.label}
              </button>
            )}
            <button
              onClick={() => {
                setToast(null);
                setToastAction(null);
              }}
              aria-label="Dismiss"
              className="text-zinc-500 hover:text-zinc-100 cursor-pointer shrink-0"
            >
              ✕
            </button>
          </div>
        </div>
      )}

      {/* Command Palette (Cmd+K) & Time Machine Search */}
      {showPalette && (
        <div
          onClick={() => setShowPalette(false)}
          className="k-scrim"
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="k-sheet" style={{ maxWidth: 584, alignSelf: 'flex-start' }}
          >
            <input
              autoFocus
              value={paletteQuery}
              onChange={(e) => setPaletteQuery(e.target.value)}
              placeholder="Search downloads (filename, host, SHA-256) or run a command..."
              className="pu-palette-input"
            />
            <div className="max-h-72 overflow-y-auto divide-y divide-zinc-800/70 text-xs font-mono">
              <div className="p-2 flex flex-wrap gap-1.5 bg-zinc-950/60">
                <button
                  onClick={() => {
                    setShowPalette(false);
                    setShowAdd(true);
                  }}
                  className="px-2.5 py-1 rounded border border-zinc-800 hover:border-cyan-400 cursor-pointer"
                >
                  Add download
                </button>
                <button
                  onClick={() => {
                    cycleCallMode();
                    setShowPalette(false);
                  }}
                  className="px-2.5 py-1 rounded border border-zinc-800 hover:border-amber-400 cursor-pointer"
                >
                  Call mode: {callModeLabel === 'OFF' ? 'off' : callModeLabel === 'AUTO' ? 'auto' : 'force'}
                </button>
                <button
                  onClick={() => {
                    setShowPalette(false);
                    setQueueHeld(!snapshot.queueHeld);
                  }}
                  className="px-2.5 py-1 rounded border border-zinc-800 hover:border-cyan-400 cursor-pointer"
                >
                  {snapshot.queueHeld ? 'Release queue' : 'Hold queue'}
                </button>
                <button
                  onClick={() => {
                    setShowPalette(false);
                    openSettings();
                  }}
                  className="px-2.5 py-1 rounded border border-zinc-800 hover:border-cyan-400 cursor-pointer"
                >
                  Settings
                </button>
              </div>
              {snapshot.downloads
                .filter((d) => {
                  const q = paletteQuery.trim().toLowerCase();
                  if (!q) return true;
                  return (
                    d.filename.toLowerCase().includes(q) ||
                    d.host.toLowerCase().includes(q) ||
                    d.url.toLowerCase().includes(q) ||
                    (d.sha256 ?? '').toLowerCase().includes(q)
                  );
                })
                .slice(0, 12)
                .map((d) => (
                  <button
                    key={d.id}
                    onClick={() => {
                      setSelectedId(d.id);
                      setShowPalette(false);
                    }}
                    className="w-full px-4 py-2.5 text-left hover:bg-zinc-800/70 flex items-center justify-between gap-2 cursor-pointer"
                  >
                    <div className="min-w-0">
                      <div className="text-zinc-100 truncate">{d.filename}</div>
                      <div className="text-[11px] text-zinc-500 truncate">{d.host}</div>
                    </div>
                    <span className="text-[11px] text-zinc-500 shrink-0 capitalize">{d.status}</span>
                  </button>
                ))}
            </div>
          </div>
        </div>
      )}
      </div>
    </div>
  );
}
