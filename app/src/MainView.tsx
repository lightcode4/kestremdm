import { useEffect, useMemo, useRef, useState, type CSSProperties, type JSX, type ReactNode } from 'react';
import type { DiskUsage, DownloadStatus, DownloadTask, RouteTest, TelemetrySnapshot } from './types';
import { formatBytes, formatEta, formatSpeed, progressPct } from './format';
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

/* The everyday view: one list, one command bar, nothing that needs reading
   twice. Everything about *why* a transfer behaves the way it does lives in
   the telemetry view, one keystroke away. */

export type Theme = 'dark' | 'light';
type Filter = 'all' | 'active' | 'waiting' | 'done' | 'failed';

const FILTERS: { id: Filter; label: string; match: (s: DownloadStatus) => boolean }[] = [
  { id: 'all', label: 'All', match: () => true },
  { id: 'active', label: 'Active', match: (s) => s === 'active' || s === 'verifying' },
  { id: 'waiting', label: 'Waiting', match: (s) => s === 'queued' || s === 'paused' },
  { id: 'done', label: 'Done', match: (s) => s === 'completed' },
  { id: 'failed', label: 'Failed', match: (s) => s === 'failed' },
];

export function isDownloadLink(text: string): boolean {
  const t = text.trim();
  return /^(https?|ftp):\/\/\S+$/i.test(t) || t.startsWith('magnet:?');
}

interface Props {
  snapshot: TelemetrySnapshot;
  /** Free/total space on the download volume; null until the first read lands. */
  disk?: DiskUsage | null;
  /** Downloads still on screen: anything waiting out its undo window is already gone. */
  downloads: DownloadTask[];
  theme: Theme;
  /** Shared with the telemetry view, so switching views keeps your place. */
  selectedId: string | null;
  onSelect: (id: string | null) => void;
  /** A dialog is open: keyboard shortcuts belong to it, not to the list. */
  blocked: boolean;
  callModeLabel: 'OFF' | 'AUTO' | 'FORCE';
  onToggleTheme: () => void;
  onOpenTelemetry: (focusId?: string) => void;
  onQuickAdd: (url: string) => Promise<boolean>;
  onOpenAdd: (url?: string) => void;
  onOpenSettings: () => void;
  onCycleCallMode: () => void;
  onToggle: (task: DownloadTask) => void;
  onRemove: (task: DownloadTask) => void;
  /** One act, one undo window: the whole range goes at once. */
  onRemoveMany: (tasks: DownloadTask[]) => void;
  /** Re-route one download: `null` follows Settings, `direct`, or a proxy URL. */
  onReroute: (task: DownloadTask, proxy: string | null) => void;
  /** One real request through a route, for the row menu's Test line. */
  onTestRoute: (proxy: string | null) => Promise<RouteTest>;
  onPauseAll: () => void;
  onResumeAll: () => void;
  /** Takes finished downloads off the list (one Undo); the files stay where they are. */
  onClearFinished: () => void;
  /** Stop Queue: nothing queued starts on its own until released. */
  onSetQueueHeld: (held: boolean) => void;
  onReveal: (path: string) => void;
  onOpenFile: (path: string) => void;
}

export default function MainView(p: Props) {
  const [command, setCommand] = useState('');
  const [adding, setAdding] = useState(false);
  const [filter, setFilter] = useState<Filter>('all');
  const [kind, setKind] = useState<Kind | 'all'>('all');
  const [hotKind, setHotKind] = useState<Kind | null>(null);
  const [sort, setSort] = useState<Sort>('newest');
  /* A range, not just a cursor. ⇧click and ⇧↑/↓ extend it, and only then does
     the action bar appear: a permanently visible toolbar of half-disabled
     verbs is the thing this app is trying not to be. */
  const [sel, setSel] = useState<string[]>([]);
  /* Whether the file-type branch is folded. Remembered across launches: a rail
     you collapsed on purpose should stay collapsed. */
  const [typesClosed, setTypesClosed] = useState(() => {
    try {
      return localStorage.getItem('pu.lib.types') === 'closed';
    } catch {
      return false;
    }
  });
  useEffect(() => {
    try {
      localStorage.setItem('pu.lib.types', typesClosed ? 'closed' : 'open');
    } catch {
      /* private mode, no storage: folding just won't survive a restart */
    }
  }, [typesClosed]);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const isLink = isDownloadLink(command);
  const q = isLink ? '' : command.trim().toLowerCase();

  const counts = useMemo(() => {
    const c = {} as Record<Filter, number>;
    for (const f of FILTERS) c[f.id] = p.downloads.filter((d) => f.match(d.status)).length;
    return c;
  }, [p.downloads]);

  const library = useMemo(() => libraryStats(p.downloads), [p.downloads]);

  const rows = useMemo(() => {
    const f = FILTERS.find((x) => x.id === filter)!;
    const list = p.downloads.filter(
      (d) =>
        f.match(d.status) &&
        (kind === 'all' || kindOf(d) === kind) &&
        (!q || d.filename.toLowerCase().includes(q) || d.host.toLowerCase().includes(q))
    );
    return sortDownloads(list, sort);
  }, [p.downloads, filter, kind, q, sort]);

  // Days only make sense as headings while the list is in date order.
  const groups = useMemo(() => groupByDay(rows, sort), [rows, sort]);

  const schedule = queueSchedule(p.snapshot);
  const held = !!p.snapshot.queueHeld;
  const queueLine = useMemo(
    () => queueLines(p.downloads, schedule, held),
    [p.downloads, schedule.open, schedule.start, held]
  );

  const current = rows.find((r) => r.id === p.selectedId) ?? null;
  const setCursor = p.onSelect;

  /* Everything the bar can act on, in list order, so "Remove" removes them the
     way they are read on screen. Ids that left the list (removed, filtered out)
     simply drop. */
  const picked = rows.filter((d) => sel.includes(d.id));
  const pickedIds = picked.map((d) => d.id);
  const movable = picked.filter((d) => d.status === 'active' || d.status === 'queued');
  const resumable = picked.filter((d) => d.status === 'paused' || d.status === 'failed');
  const showable = picked.filter((d) => d.fileExists);

  function pick(d: DownloadTask, e: { shiftKey: boolean; metaKey: boolean; ctrlKey: boolean }) {
    const at = rows.indexOf(d);
    const from = current ? rows.indexOf(current) : -1;
    if (e.shiftKey && from >= 0 && at >= 0) {
      const [lo, hi] = from < at ? [from, at] : [at, from];
      setSel(rows.slice(lo, hi + 1).map((r) => r.id));
      setCursor(d.id);
      return;
    }
    if (e.metaKey || e.ctrlKey) {
      setSel((prev) => (prev.includes(d.id) ? prev.filter((x) => x !== d.id) : [...prev, d.id]));
      setCursor(d.id);
      return;
    }
    setSel([]);
    setCursor(d.id);
  }

  function runAll(list: DownloadTask[], fn: (d: DownloadTask) => void) {
    for (const d of list) fn(d);
  }

  const active = p.downloads.filter((d) => d.status === 'active');
  const paused = p.downloads.filter((d) => d.status === 'paused');
  const finished = p.downloads.filter((d) => d.status === 'completed');
  const bytesLeft = p.downloads.reduce(
    (n, d) =>
      d.status !== 'completed' && d.totalBytes ? n + Math.max(0, d.totalBytes - d.downloadedBytes) : n,
    0
  );

  async function submitCommand(withOptions: boolean) {
    const url = command.trim();
    if (!isDownloadLink(url) || adding) return;
    if (withOptions) {
      p.onOpenAdd(url);
      setCommand('');
      return;
    }
    setAdding(true);
    const added = await p.onQuickAdd(url);
    setAdding(false);
    if (added) {
      setCommand('');
      setFilter('all');
    }
  }

  function primaryAction(task: DownloadTask) {
    if (task.status === 'completed') p.onOpenFile(task.destination);
    else p.onToggle(task);
  }

  // Keyboard: the list is driven like a launcher. Arrows or j/k move, Space
  // pauses, Return opens, Delete removes (with the usual undo), I inspects.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (p.blocked || e.metaKey || e.ctrlKey || e.altKey) return;
      const el = e.target as HTMLElement | null;
      const typing = el?.tagName === 'INPUT' || el?.tagName === 'TEXTAREA' || el?.isContentEditable;
      if (e.key === '/' && !typing) {
        e.preventDefault();
        inputRef.current?.focus();
        return;
      }
      if (!typing && (e.key === 'h' || e.key === 'H') && !e.shiftKey) {
        e.preventDefault();
        p.onSetQueueHeld(!held);
        return;
      }
      if (typing || rows.length === 0) return;
      const i = current ? rows.indexOf(current) : -1;
      const move = (d: number) => {
        e.preventDefault();
        const next = rows[Math.max(0, Math.min(rows.length - 1, i + d))];
        // ⇧ moves and grows the range instead of replacing the cursor.
        if (e.shiftKey) {
          setSel((prev) => {
            const base = prev.length > 0 ? prev : current ? [current.id] : [];
            return base.includes(next.id) ? base : [...base, next.id];
          });
        }
        setCursor(next.id);
      };
      switch (e.key) {
        case 'ArrowDown':
        case 'j':
          move(1);
          break;
        case 'ArrowUp':
        case 'k':
          move(i < 0 ? 1 : -1);
          break;
        case ' ':
          if (e.shiftKey) {
            e.preventDefault();
            if (active.length > 0) p.onPauseAll();
            else if (paused.length > 0) p.onResumeAll();
          } else if (current && current.status !== 'completed') {
            e.preventDefault();
            p.onToggle(current);
          }
          break;
        case 'Enter':
          if (current) {
            e.preventDefault();
            primaryAction(current);
          }
          break;
        case 'Backspace':
        case 'Delete':
          if (picked.length > 1) {
            e.preventDefault();
            p.onRemoveMany(picked);
            setSel([]);
          } else if (current) {
            e.preventDefault();
            const next = rows[i + 1] ?? rows[i - 1] ?? null;
            p.onRemove(current);
            setCursor(next?.id ?? null);
          }
          break;
        case 'i':
          if (current) p.onOpenTelemetry(current.id);
          break;
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  useEffect(() => {
    if (current) document.getElementById(`pu-row-${current.id}`)?.scrollIntoView({ block: 'nearest' });
  }, [current?.id]);

  /* The bridge binding a port is all this view knows. Saying "extension
     connected" while the port is merely listening is a claim the snapshot
     cannot support: an app with no extension installed printed it anyway. */
  const bridge = p.snapshot.bridgeListening
    ? { tone: 'ok', text: `Extension bridge listening · :${p.snapshot.bridgePort}` }
    : p.snapshot.bridgeError
      ? { tone: 'bad', text: `Extension bridge down — ${p.snapshot.bridgeError}` }
      : { tone: 'idle', text: 'Starting extension bridge…' };

  return (
    <div className="pu" data-theme={p.theme}>
      <header className="pu-bar">
        <div className="pu-brand">
          <img src="/kestrel-mark.png" alt="" />
          <span>KestremDM</span>
        </div>

        <div className="pu-command" data-link={isLink || undefined}>
          {isLink ? <IconArrowDown /> : <IconSearch />}
          <input
            ref={inputRef}
            value={command}
            onChange={(e) => setCommand(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                if (isLink) submitCommand(e.shiftKey);
                else if (rows[0]) {
                  setCursor(rows[0].id);
                  inputRef.current?.blur();
                }
              } else if (e.key === 'ArrowDown' && rows[0]) {
                e.preventDefault();
                setCursor((current ?? rows[0]).id);
                inputRef.current?.blur();
              } else if (e.key === 'Escape') {
                if (command) setCommand('');
                else inputRef.current?.blur();
              }
            }}
            placeholder="Paste a link to download, or type to filter"
            aria-label="Paste a link to download, or type to filter"
            spellCheck={false}
          />
          {isLink ? (
            <span className="pu-hint">
              {adding ? 'Adding…' : (
                <>
                  <kbd>↵</kbd> Download <kbd>⇧↵</kbd> Options
                </>
              )}
            </span>
          ) : (
            <kbd className="pu-hint-key">/</kbd>
          )}
        </div>

        <div className="pu-actions">
          {p.snapshot.speedLimitBps !== null && (
            <button
              className="pu-chip"
              onClick={p.onOpenSettings}
              title="Bandwidth cap — click to change"
            >
              Cap {formatSpeed(p.snapshot.speedLimitBps)}
            </button>
          )}
          <button
            className="pu-chip"
            data-on={p.callModeLabel !== 'OFF' || undefined}
            onClick={p.onCycleCallMode}
            title="Throttle downloads during calls: Off → Auto (detects Zoom/Meet/Discord) → Force"
          >
            Call · {p.callModeLabel === 'OFF' ? 'Off' : p.callModeLabel === 'AUTO' ? 'Auto' : 'Force'}
          </button>
          <button
            className="pu-icon"
            onClick={p.onToggleTheme}
            aria-label={p.theme === 'dark' ? 'Switch to light theme' : 'Switch to dark theme'}
            title={p.theme === 'dark' ? 'Light theme' : 'Dark theme'}
          >
            {p.theme === 'dark' ? <IconSun /> : <IconMoon />}
          </button>
          <button className="pu-icon" onClick={p.onOpenSettings} aria-label="Settings" title="Settings">
            <IconSliders />
          </button>
          <button className="pu-switch" onClick={() => p.onOpenTelemetry()} title="Telemetry view (⌘2)">
            <IconPulse />
            Telemetry
          </button>
          <button className="pu-add" onClick={() => p.onOpenAdd()} title="Add downloads: links, batches, torrents, page scans (⌘N)">
            <IconPlus />
            Add
          </button>
        </div>
      </header>

      <div className="pu-body">
      <aside className="pu-rail" aria-label="Library">
        <div className="pu-rail-head">
          <span>Library</span>
          <b>{formatBytes(library.bytes)}</b>
        </div>
        {library.bytes > 0 && (
          <div
            className="pu-strip"
            role="img"
            aria-label={library.stats.map((k) => `${k.label} ${formatBytes(k.bytes)}`).join(', ')}
          >
            {library.stats
              .filter((k) => k.bytes > 0)
              .map((k) => (
                <i
                  key={k.id}
                  style={{ flexGrow: k.bytes }}
                  data-on={kind === k.id || hotKind === k.id || undefined}
                  title={`${k.label} · ${formatBytes(k.bytes)}`}
                />
              ))}
          </div>
        )}
        {/* A branch, not five equal rows. "Archives" and "Other" are parts of
            "All downloads", and the rail never said so: the caret, the 20px
            indent and the hairline down the caret column are the only things
            that changed — the glyph still starts at x 26 for root and children,
            so nothing in either column moved. */}
        <nav className="pu-tree" aria-label="File types">
          <div className="pu-tree-head" data-on={kind === 'all' || undefined}>
            <button
              className="pu-caret"
              aria-expanded={!typesClosed}
              aria-label={typesClosed ? 'Show file types' : 'Hide file types'}
              title={typesClosed ? 'Show file types' : 'Hide file types'}
              onClick={() => {
                setTypesClosed((v) => {
                  // A closed branch cannot be the active filter: folding the
                  // list away while "Archives" still narrows the downloads
                  // would leave a filter running with no visible cause.
                  if (!v) setKind('all');
                  return !v;
                });
              }}
            >
              <IconCaret />
            </button>
            <button className="pu-tree-all" aria-pressed={kind === 'all'} onClick={() => setKind('all')}>
              <IconStack />
              <span>All downloads</span>
              <em>{p.downloads.length}</em>
            </button>
          </div>
          {!typesClosed && (
        <div className="pu-kinds" role="group" aria-label="Kinds">
          {library.stats.map((k) => (
            <button
              key={k.id}
              aria-pressed={kind === k.id}
              onClick={() => setKind(kind === k.id ? 'all' : k.id)}
              onMouseEnter={() => setHotKind(k.id)}
              onMouseLeave={() => setHotKind(null)}
              title={`${k.count} · ${formatBytes(k.bytes)}`}
            >
              {KIND_ICON[k.id]}
              <span>{k.label}</span>
              <small>{formatBytes(k.bytes)}</small>
              <em>{k.count}</em>
            </button>
          ))}
        </div>
          )}
        </nav>

        {/* Disk and the queue are one block at the rail's foot: one rule above
            the pair, one gap, and the pair — not each half — takes the slack. */}
        <div className="pu-rail-foot">
        {p.disk && p.disk.total > 0 && (
          <div
            className="pu-disk"
            data-low={bytesLeft > p.disk.free || undefined}
            title={`${p.disk.path} · ${formatBytes(p.disk.free)} free of ${formatBytes(p.disk.total)}`}
          >
            <div className="pu-rail-label">Disk</div>
            <p className="pu-disk-line">
              <b>{formatBytes(p.disk.free)}</b> free
            </p>
            <p className="pu-disk-total">of {formatBytes(p.disk.total)}</p>
            <div className="pu-disk-bar" aria-hidden="true">
              <i style={{ width: `${Math.min(100, ((p.disk.total - p.disk.free) / p.disk.total) * 100)}%` }} />
            </div>
            {bytesLeft > 0 && (
              <p className="pu-disk-need" data-over={bytesLeft > p.disk.free || undefined}>
                {bytesLeft > p.disk.free
                  ? `Not enough room for the remaining ${formatBytes(bytesLeft)}`
                  : `${formatBytes(bytesLeft)} still to fetch`}
              </p>
            )}
          </div>
        )}
        <div className="pu-queue" data-held={held || undefined}>
          <div className="pu-queue-head">
            <span className="pu-rail-label" id="pu-hold-label">Queue</span>
            <button
              className="pu-hold"
              role="switch"
              aria-checked={held}
              aria-labelledby="pu-hold-label pu-hold-text"
              onClick={() => p.onSetQueueHeld(!held)}
              title={held ? 'Release the queue: waiting downloads start (H)' : 'Hold the queue: nothing new starts; running downloads carry on (H)'}
            >
              <span id="pu-hold-text">{held ? 'Held' : 'Hold'}</span>
              <i aria-hidden="true" />
            </button>
          </div>
          <p>
            {counts.waiting > 0 ? `${counts.waiting} waiting` : 'Nothing waiting'} ·{' '}
            {p.snapshot.queueConfig.maxConcurrentDownloads} at a time
          </p>
          {held ? (
            <p data-closed>Held · nothing new starts</p>
          ) : (
            <p data-closed={!schedule.open || undefined}>{schedule.text}</p>
          )}
          <button className="pu-link" onClick={p.onOpenSettings}>
            Change
          </button>
        </div>
        </div>
        {finished.length > 0 && (
          <button className="pu-clear" onClick={p.onClearFinished} title="Takes them off the list. The files stay on disk.">
            Clear {finished.length} finished
          </button>
        )}
      </aside>

      <section className="pu-main">
      <div className="pu-sub">
        <div className="pu-summary" aria-live="polite">
          {active.length > 0 ? (
            <>
              <SpeedFigure bps={p.snapshot.totalSpeedBps} />
              <span>
                {active.length} active
                {bytesLeft > 0 && ` · ${formatBytes(bytesLeft)} left`}
              </span>
            </>
          ) : (
            <>
              <b className="pu-idle">Idle</b>
              <span>
                {p.downloads.length === 0
                  ? 'Nothing queued'
                  : `${counts.done} done${counts.waiting ? ` · ${counts.waiting} ${held ? 'held' : 'waiting'}` : ''}`}
              </span>
            </>
          )}
        </div>
        <HoverLine snapshot={p.snapshot} live={active.length > 0} />
        <div className="pu-filters">
        <div className="pu-tabs" role="tablist" aria-label="Filter downloads">
          {FILTERS.map((f) => (
            <button
              key={f.id}
              role="tab"
              aria-selected={filter === f.id}
              onClick={() => setFilter(f.id)}
            >
              {f.label}
              {f.id !== 'all' && counts[f.id] > 0 && <span>{counts[f.id]}</span>}
            </button>
          ))}
        </div>
        <label className="pu-sort" title="Sort">
          <IconSort />
          <select value={sort} onChange={(e) => setSort(e.target.value as Sort)} aria-label="Sort downloads">
            {SORTS.map((s) => (
              <option key={s.id} value={s.id}>
                {s.label}
              </option>
            ))}
          </select>
        </label>
        {active.length > 0 ? (
          <button className="pu-chip pu-bulk" onClick={p.onPauseAll} title="Pause every download (⇧Space)">
            <IconPause />
            Pause all
          </button>
        ) : paused.length > 0 ? (
          <button className="pu-chip pu-bulk" onClick={p.onResumeAll} title="Resume every paused download (⇧Space)">
            <IconPlay />
            Resume all
          </button>
        ) : null}
        </div>
      </div>

      {/* The bar exists only while a range does. Each verb is enabled by what
          the range can actually do, so it never shows a dead control. */}
      {picked.length > 1 && (
        <div className="pu-selbar" role="toolbar" aria-label={`${picked.length} downloads selected`}>
          <b>{picked.length} selected</b>
          <div className="pu-selbar-acts">
            <button disabled={movable.length === 0} onClick={() => runAll(movable, p.onToggle)}>
              Pause
            </button>
            <button disabled={resumable.length === 0} onClick={() => runAll(resumable, p.onToggle)}>
              Resume
            </button>
            <button disabled={showable.length === 0} onClick={() => runAll(showable, (d) => p.onReveal(d.destination))}>
              Show in folder
            </button>
            <button
              onClick={() => {
                p.onRemoveMany(picked);
                setSel([]);
              }}
            >
              Remove
            </button>
          </div>
          <button className="pu-link" onClick={() => setSel([])}>
            Clear
          </button>
        </div>
      )}

      <div
        className="pu-list"
        ref={listRef}
        role="listbox"
        aria-label="Downloads"
        aria-activedescendant={current ? `pu-row-${current.id}` : undefined}
      >
        {rows.length === 0 ? (
          <Empty hasAny={p.downloads.length > 0} filtering={!!q || filter !== 'all'} onAdd={() => p.onOpenAdd()} />
        ) : (
          groups.map((g) => (
            <div key={g.key} role="group" aria-labelledby={g.label ? `pu-day-${g.key}` : undefined} className="pu-group">
              {g.label && (
                <div className="pu-day" id={`pu-day-${g.key}`}>
                  <span>{g.label}</span>
                  <small>
                    {g.rows.length} · {formatBytes(g.bytes)}
                  </small>
                </div>
              )}
              {g.rows.map((d, k) => (
            <Row
              key={d.id}
              order={k}
              task={d}
              line={queueLine[d.id]}
              selected={current?.id === d.id || sel.includes(d.id)}
              onSelect={(e) => pick(d, e)}
              onPrimary={() => primaryAction(d)}
              onToggle={() => p.onToggle(d)}
              onReveal={() => p.onReveal(d.destination)}
              onRemove={() => p.onRemove(d)}
              onRoute={(proxy) => p.onReroute(d, proxy)}
              onTestRoute={p.onTestRoute}
              onInspect={() => p.onOpenTelemetry(d.id)}
            />
              ))}
            </div>
          ))
        )}
      </div>
      </section>
      </div>

      <footer className="pu-foot">
        <span className="pu-bridge" data-tone={bridge.tone} title={bridge.text}>
          <i />
          {bridge.text}
        </span>
        {/* Each pair is one unit. Run together as a sentence the legend read as
            "Space pause⇧Space all", which is not a sentence anyone can parse. */}
        <span className="pu-keys" aria-hidden="true">
          <span><kbd>↑</kbd><kbd>↓</kbd> select</span>
          <span><kbd>Space</kbd> pause</span>
          <span><kbd>⇧Space</kbd> pause all</span>
          <span><kbd>↵</kbd> open</span>
          <span><kbd>⌫</kbd> remove</span>
          <span><kbd>I</kbd> inspect</span>
          <span><kbd>H</kbd> hold</span>
          <span><kbd>⌘K</kbd> commands</span>
        </span>
      </footer>
    </div>
  );
}

export function statusLine(d: DownloadTask, line?: string): { text: string; tone?: 'acc' | 'bad' | 'muted' } {
  switch (d.status) {
    case 'active':
      return { text: formatSpeed(d.speedBps), tone: 'acc' };
    case 'verifying':
      return { text: 'Verifying', tone: 'acc' };
    case 'queued':
      // The engine can hold a queued task on purpose: it does not fit alongside
      // what is already running. Saying "Queued" there would look like a bug.
      return d.error?.startsWith('Waiting for space')
        ? { text: 'Waiting for space', tone: 'bad' }
        : { text: line ?? 'Queued', tone: 'muted' };
    case 'paused':
      return { text: 'Paused', tone: 'muted' };
    case 'completed':
      return { text: d.sha256 && d.expectedSha256 ? 'Verified' : 'Done', tone: 'muted' };
    case 'failed':
      return { text: 'Failed', tone: 'bad' };
  }
}

function metaLine(d: DownloadTask): string {
  const parts = [d.host];
  if (d.status === 'completed') {
    if (d.totalBytes) parts.push(formatBytes(d.totalBytes));
    parts.push(`finished ${clock(d.updatedAt)}`);
  } else if (d.totalBytes) {
    parts.push(`${formatBytes(d.downloadedBytes)} of ${formatBytes(d.totalBytes)}`);
    if (d.status === 'active' && d.speedBps > 0) {
      parts.push(`${formatEta((d.totalBytes - d.downloadedBytes) / d.speedBps)} left`);
    }
  } else if (d.downloadedBytes > 0) {
    parts.push(formatBytes(d.downloadedBytes));
  }
  // A download with its own route is the exception, so say which way it went —
  // otherwise "why is this one slower" has no answer in the list.
  if (d.proxy) {
    if (d.proxy === 'direct') parts.push('direct');
    else {
      const m = d.proxy.match(/^[a-z0-9]+:\/\/(?:[^@]*@)?([^/:]+)/i);
      parts.push(m ? `via ${m[1]}` : 'via proxy');
    }
  }
  if ((d.status === 'failed' || d.status === 'queued') && d.error) {
    // The status column already says "Waiting for space"; the meta line is for
    // the numbers, not the phrase twice.
    parts.push(d.error.replace(/^Waiting for space: /, ''));
  }
  return parts.join(' · ');
}

/* Route for one download. Three answers, the same three the Add dialog offers,
   because "why is this one going somewhere else" should never need a guess.
   A task that is transferring cannot be re-routed — the engine refuses, and
   saying so here beats a button that appears to work and does nothing. */
function RouteMenu(props: {
  current: string | null;
  busy: boolean;
  onPick: (proxy: string | null) => void;
  onTest: (proxy: string | null) => Promise<RouteTest>;
  onClose: () => void;
}) {
  const [custom, setCustom] = useState(props.current && props.current !== 'direct' ? props.current : '');
  const [open, setOpen] = useState(!!(props.current && props.current !== 'direct'));
  // Testing is allowed while a transfer is running: it asks the route a
  // question, it does not change the task.
  // What the Test button asks about: the address in the box if you have typed
  // one, otherwise the route the download is actually on. Testing what is on
  // screen beats testing what is saved and leaving you to spot the difference.
  const target = open && custom.trim() ? custom.trim() : props.current;
  const [test, setTest] = useState<RouteTest | null>(null);
  const [testing, setTesting] = useState(false);
  // The menu hangs below its button, which is fine until the row is near the
  // bottom of the list: then half of it — including this Test line, which is at
  // the end — is clipped by the scrolling pane and cannot be reached at all.
  // Measured against the button, not against the menu, so deciding "up" does
  // not change the thing being measured and flip back and forth.
  const [flip, setFlip] = useState(false);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const away = (e: MouseEvent) => {
      if (box.current && !box.current.contains(e.target as Node)) props.onClose();
    };
    const esc = (e: KeyboardEvent) => {
      if (e.key === 'Escape') props.onClose();
    };
    document.addEventListener('mousedown', away);
    document.addEventListener('keydown', esc);
    return () => {
      document.removeEventListener('mousedown', away);
      document.removeEventListener('keydown', esc);
    };
  }, [props]);

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const check = () => {
      const wrap = el.parentElement;
      if (!wrap) return;
      let scroller: HTMLElement | null = wrap.parentElement;
      while (scroller && !/(auto|scroll)/.test(getComputedStyle(scroller).overflowY)) {
        scroller = scroller.parentElement;
      }
      const limits = scroller
        ? scroller.getBoundingClientRect()
        : { top: 0, bottom: window.innerHeight };
      const at = wrap.getBoundingClientRect();
      const need = el.offsetHeight + 12;
      setFlip(at.bottom + need > limits.bottom && at.top - need > limits.top);
    };
    check();
    const ro = new ResizeObserver(check);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const pick = (proxy: string | null) => {
    if (props.busy) return;
    props.onPick(proxy);
  };

  const runTest = async (proxy: string | null) => {
    setTesting(true);
    try {
      setTest(await props.onTest(proxy));
    } catch {
      setTest({ via: proxy ?? 'system', target: '', ok: false, status: null, ms: 0, error: 'the app could not run the test' });
    } finally {
      setTesting(false);
    }
  };

  return (
    <div className="pu-routemenu" ref={box} data-flip={flip || undefined} onClick={(e) => e.stopPropagation()} role="menu">
      <div className="pu-routemenu-head">Route for this download</div>
      <button role="menuitemradio" aria-checked={props.current === null} disabled={props.busy} onClick={() => pick(null)}>
        <span>Follow Settings</span>
        {props.current === null && <b aria-hidden="true">✓</b>}
      </button>
      <button role="menuitemradio" aria-checked={props.current === 'direct'} disabled={props.busy} onClick={() => pick('direct')}>
        <span>Direct — no proxy</span>
        {props.current === 'direct' && <b aria-hidden="true">✓</b>}
      </button>
      <button
        role="menuitemradio"
        aria-checked={!!props.current && props.current !== 'direct'}
        disabled={props.busy}
        onClick={() => setOpen(true)}
      >
        <span>Through a proxy…</span>
        {!!props.current && props.current !== 'direct' && <b aria-hidden="true">✓</b>}
      </button>
      {open && (
        <div className="pu-routemenu-custom">
          <input
            value={custom}
            placeholder="socks5h://host:1080"
            aria-label="Proxy address for this download"
            disabled={props.busy}
            onChange={(e) => setCustom(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && custom.trim()) pick(custom.trim());
            }}
          />
          <button disabled={props.busy || !custom.trim()} onClick={() => pick(custom.trim())}>
            Apply
          </button>
        </div>
      )}
      <div className="pu-routemenu-test">
        <button
          className="pu-routemenu-testbtn"
          disabled={testing}
          title="Send one real request through this route — the download is not touched"
          onClick={() => runTest(target)}
        >
          {testing ? 'Testing…' : 'Test this route'}
        </button>
        {test && (
          <div className="pu-routetest" data-ok={test.ok || undefined} role="status">
            {test.ok ? (
              <>
                Works — HTTP {test.status ?? '200'} in {test.ms} ms
                <span className="pu-routetest-where"> from {test.via}</span>
              </>
            ) : (
              <>
                Failed after {test.ms} ms
                <span className="pu-routetest-where"> — {test.error}</span>
              </>
            )}
          </div>
        )}
      </div>
      {props.busy && <div className="pu-routemenu-note">Pause it first — a running transfer keeps the route it started with.</div>}
    </div>
  );
}

function Row(props: {
  task: DownloadTask;
  /** Position in its group, so rows arriving together come in one after another. */
  order: number;
  /** Where a queued download stands: "Next", "3rd in line", "Starts 01:00". */
  line?: string;
  selected: boolean;
  onSelect: (e: { shiftKey: boolean; metaKey: boolean; ctrlKey: boolean }) => void;
  onPrimary: () => void;
  onToggle: () => void;
  onReveal: () => void;
  onRemove: () => void;
  onRoute: (proxy: string | null) => void;
  onTestRoute: (proxy: string | null) => Promise<RouteTest>;
  onInspect: () => void;
}) {
  const d = props.task;
  const pct = progressPct(d);
  const status = statusLine(d, props.line);
  const canToggle = d.status !== 'completed' && d.status !== 'verifying';
  const ribbon = hasRibbon(d);
  const [menu, setMenu] = useState(false);
  return (
    <div
      id={`pu-row-${d.id}`}
      className="pu-row"
      role="option"
      aria-selected={props.selected}
      data-status={d.status}
      data-ribbon={ribbon || undefined}
      /* The menu hangs below the button and therefore over the next row. Rows
         paint in DOM order, so without this the next row — and its hairline —
         sits on top of the open menu and swallows the clicks. */
      data-menu={menu || undefined}
      style={{ '--k': Math.min(props.order, 14) } as CSSProperties}
      onClick={props.onSelect}
      onDoubleClick={props.onPrimary}
    >
      <div className="pu-glyph" aria-hidden="true">
        <KindIcon task={d} />
      </div>
      <div className="pu-text">
        <div className="pu-name" title={d.filename}>
          {d.filename}
        </div>
        <div className="pu-meta" title={metaLine(d)}>
          {metaLine(d)}
        </div>
        {ribbon && <SegmentRibbon task={d} />}
      </div>
      <div className="pu-status" data-tone={status.tone}>
        {status.text}
      </div>
      <div className="pu-rowacts">
        {canToggle && (
          <button
            onClick={(e) => {
              e.stopPropagation();
              props.onToggle();
            }}
            aria-label={d.status === 'active' ? `Pause ${d.filename}` : `Resume ${d.filename}`}
            title={d.status === 'active' ? 'Pause (Space)' : d.status === 'failed' ? 'Retry (Space)' : 'Resume (Space)'}
          >
            {d.status === 'active' ? <IconPause /> : d.status === 'failed' ? <IconRetry /> : <IconPlay />}
          </button>
        )}
        {d.fileExists && (
          <button
            onClick={(e) => {
              e.stopPropagation();
              props.onReveal();
            }}
            aria-label={`Show ${d.filename} in folder`}
            title="Show in folder"
          >
            <IconFolder />
          </button>
        )}
        <div className="pu-routewrap">
          <button
            onClick={(e) => {
              e.stopPropagation();
              setMenu((v) => !v);
            }}
            aria-label={`Route for ${d.filename}`}
            aria-expanded={menu}
            title={d.proxy ? (d.proxy === 'direct' ? 'Route: direct' : `Route: ${d.proxy}`) : 'Route: follows Settings'}
            data-custom={!!d.proxy && d.proxy !== 'direct' ? 'yes' : undefined}
          >
            <IconRoute />
          </button>
          {menu && (
            <RouteMenu
              current={d.proxy ?? null}
              busy={d.status === 'active' || d.status === 'verifying'}
              onPick={(proxy) => {
                setMenu(false);
                props.onRoute(proxy);
              }}
              onTest={props.onTestRoute}
              onClose={() => setMenu(false)}
            />
          )}
        </div>
        <button
          onClick={(e) => {
            e.stopPropagation();
            props.onInspect();
          }}
          aria-label={`Inspect ${d.filename} in the telemetry view`}
          title="Inspect (I)"
        >
          <IconPulse />
        </button>
        <button
          onClick={(e) => {
            e.stopPropagation();
            props.onRemove();
          }}
          aria-label={`Remove ${d.filename}`}
          title="Remove (⌫)"
        >
          <IconX />
        </button>
      </div>
      {/* Without a segment map, the row's bottom hairline is the progress meter. */}
      {!ribbon && d.status !== 'completed' && (
        <div className="pu-meter" aria-hidden="true">
          <span style={{ width: `${pct}%` }} />
        </div>
      )}
    </div>
  );
}

/* ---------- the signature: what the engine is actually doing ---------- */

/** A download gets a segment map once it is split across connections and its size is known. */
export function hasRibbon(d: DownloadTask): boolean {
  return d.status !== 'completed' && !!d.totalBytes && d.segments.length > 1;
}

/** One cell per connection, as wide as its byte range, filling as it lands. Amber marks a
 * connection that split off to take work from a slower one: the engine's lightning. */
export function SegmentRibbon({ task }: { task: DownloadTask }) {
  const segs = [...task.segments].sort((a, b) => a.startByte - b.startByte);
  const done = segs.filter((s) => s.completed).length;
  const stolen = segs.filter((s) => s.stolen).length;
  const failing = segs.filter((s) => !s.completed && s.lastError).length;
  const label =
    `${segs.length} connections, ${done} finished` +
    (stolen ? `, ${stolen} took over work from slower ones` : '') +
    (failing ? `, ${failing} retrying after errors` : '');
  return (
    <div className="pu-ribbon" role="img" aria-label={label} title={label}>
      {segs.map((s) => {
        const size = Math.max(1, s.endByte - s.startByte + 1);
        const fill = s.completed ? 1 : Math.min(1, s.downloadedBytes / size);
        return (
          <i
            key={s.index}
            style={{ flexGrow: size }}
            data-done={s.completed || undefined}
            data-stolen={s.stolen || undefined}
            data-err={(!s.completed && !!s.lastError) || undefined}
            data-live={(!s.completed && s.speedBps > 0) || undefined}
          >
            <b style={{ width: `${fill * 100}%` }} />
          </i>
        );
      })}
    </div>
  );
}

function SpeedFigure({ bps }: { bps: number }) {
  const [value, unit] = formatSpeed(bps).split(' ');
  return (
    <b className="pu-figure">
      {value}
      <small>{unit}</small>
    </b>
  );
}

/* The last 90 seconds of total throughput. Kept outside the component so switching to
   telemetry and back does not wipe the trace. */
const TRACE_MS = 90_000;
const trace: { t: number; v: number }[] = [];
let traced: TelemetrySnapshot | null = null;

function HoverLine({ snapshot, live }: { snapshot: TelemetrySnapshot; live: boolean }) {
  // Every snapshot is a new object, so this records exactly one sample per engine tick.
  if (snapshot !== traced) {
    traced = snapshot;
    const now = Date.now();
    trace.push({ t: now, v: snapshot.totalSpeedBps });
    while (trace.length && now - trace[0].t > TRACE_MS) trace.shift();
  }
  const W = 1000;
  const H = 40;
  const now = trace.length ? trace[trace.length - 1].t : Date.now();
  const cap = snapshot.speedLimitBps;
  const peak = Math.max(...trace.map((s) => s.v), cap ?? 0, 1024 * 1024);
  // Until 90 seconds have been seen, stretch what there is across the width,
  // so a fresh start does not look like an empty chart.
  const span = Math.min(TRACE_MS, Math.max(4_000, now - (trace[0]?.t ?? now)));
  const x = (t: number) => ((t - (now - span)) / span) * W;
  const y = (v: number) => H - 1 - (v / peak) * (H - 6);
  const pts = trace.map((s) => `${x(s.t).toFixed(1)},${y(s.v).toFixed(1)}`);
  const line = pts.length > 1 ? `M${pts.join(' L')}` : '';
  const area = line ? `${line} L${W},${H} L${x(trace[0].t).toFixed(1)},${H} Z` : '';
  const last = trace[trace.length - 1];
  // An empty chart is not a chart: with nothing moving there is no line to read,
  // and the band would only be a stray "cap" label on a dashed rule.
  const maxSeen = trace.reduce((m, s) => (s.v > m ? s.v : m), 0);
  if (maxSeen <= 1) return null;
  return (
    <div className="pu-hover" data-live={live || undefined} aria-hidden="true">
      <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none">
        <line className="pu-hover-base" x1="0" x2={W} y1={H - 0.5} y2={H - 0.5} />
        {cap !== null && <line className="pu-hover-cap" x1="0" x2={W} y1={y(cap)} y2={y(cap)} />}
        {area && <path d={area} fill="currentColor" fillOpacity="0.07" className="pu-hover-area" />}
        {line && <path className="pu-hover-line" d={line} />}
      </svg>
      {cap !== null && (
        <span className="pu-hover-caplabel" style={{ top: `${(y(cap) / H) * 100}%` }}>
          cap
        </span>
      )}
      {last && <i className="pu-hover-dot" style={{ top: `${(y(last.v) / H) * 100}%` }} />}
    </div>
  );
}

function Empty(props: { hasAny: boolean; filtering: boolean; onAdd: () => void }) {
  if (props.hasAny && props.filtering) {
    return <div className="pu-empty"><p>No downloads match.</p></div>;
  }
  return (
    <div className="pu-empty">
      <div className="pu-ribbon pu-ribbon--idle" aria-hidden="true">
        {Array.from({ length: 16 }, (_, i) => (
          <i key={i} style={{ animationDelay: `${i * 45}ms` }}>
            <b />
          </i>
        ))}
      </div>
      <div className="pu-keycaps" aria-hidden="true">
        <kbd>⌘</kbd>
        <kbd>V</kbd>
      </div>
      <p>Paste a link anywhere to start a download.</p>
      <button className="pu-link" onClick={props.onAdd}>
        Or add one with options
      </button>
    </div>
  );
}

/* ---------- icons: 16px, 1.5 stroke, drawn to match the hairlines ---------- */

function Svg(props: { children: ReactNode }) {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      {props.children}
    </svg>
  );
}
const IconSearch = () => <Svg><circle cx="11" cy="11" r="6.5" /><path d="m20 20-4.2-4.2" /></Svg>;
const IconArrowDown = () => <Svg><path d="M12 4v12" /><path d="m6.5 10.5 5.5 5.5 5.5-5.5" /><path d="M5 20h14" /></Svg>;
const IconSun = () => <Svg><circle cx="12" cy="12" r="4" /><path d="M12 2.5v2M12 19.5v2M4.6 4.6l1.4 1.4M18 18l1.4 1.4M2.5 12h2M19.5 12h2M4.6 19.4 6 18M18 6l1.4-1.4" /></Svg>;
const IconMoon = () => <Svg><path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5Z" /></Svg>;
const IconSliders = () => <Svg><path d="M4 7h10M18 7h2M4 17h4M12 17h8" /><circle cx="16" cy="7" r="2" /><circle cx="10" cy="17" r="2" /></Svg>;
const IconPulse = () => <Svg><path d="M3 12h4l2.5-6 5 12L17 12h4" /></Svg>;
const IconPause = () => <Svg><path d="M9 5v14M15 5v14" /></Svg>;
const IconPlay = () => <Svg><path d="M7 4.5v15l12-7.5Z" /></Svg>;
const IconRetry = () => <Svg><path d="M20 11a8 8 0 1 0-2.3 5.7" /><path d="M20 4v7h-7" /></Svg>;
const IconFolder = () => <Svg><path d="M3.5 7.5a2 2 0 0 1 2-2h4l2 2.5h7a2 2 0 0 1 2 2v7.5a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2Z" /></Svg>;
const IconStack = () => <Svg><path d="m12 3.5 8.5 4.5-8.5 4.5L3.5 8Z" /><path d="m3.5 12 8.5 4.5 8.5-4.5" /><path d="m3.5 16 8.5 4.5 8.5-4.5" /></Svg>;
const IconSort = () => <Svg><path d="M7 4v16M3.5 16.5 7 20l3.5-3.5" /><path d="M14 6h7M14 11h5M14 16h3" /></Svg>;
const IconPlus = () => <Svg><path d="M12 5v14M5 12h14" /></Svg>;
const IconCaret = () => <Svg><path d="m9.5 5.5 6.5 6.5-6.5 6.5" /></Svg>;
const IconX = () => <Svg><path d="M6 6l12 12M18 6 6 18" /></Svg>;
const IconRoute = () => <Svg><circle cx="6" cy="18" r="2.5" /><circle cx="18" cy="6" r="2.5" /><path d="M8.5 18H14a4 4 0 0 0 0-8H9.5a3.5 3.5 0 0 1 0-7H16" /></Svg>;

const KIND_ICON: Record<Kind, JSX.Element> = {
  video: <Svg><rect x="3.5" y="5.5" width="17" height="13" rx="2" /><path d="m10.5 9.5 4 2.5-4 2.5Z" /></Svg>,
  music: <Svg><path d="M9 18V6l10-2v12" /><circle cx="6.5" cy="18" r="2.5" /><circle cx="16.5" cy="16" r="2.5" /></Svg>,
  archives: <Svg><path d="M6 3.5h9l3.5 3.5v13.5H6Z" /><path d="M11 3.5v2M11 7.5v2M11 11.5v2" /></Svg>,
  apps: <Svg><circle cx="12" cy="12" r="8.5" /><circle cx="12" cy="12" r="2" /></Svg>,
  documents: <Svg><path d="M6 3.5h8.5L19 8v12.5H6Z" /><path d="M14 3.5V8h5" /><path d="M9 13h6M9 16.5h4" /></Svg>,
  images: <Svg><rect x="3.5" y="4.5" width="17" height="15" rx="2" /><circle cx="9" cy="9.5" r="1.5" /><path d="m4 17 5-4.5 4 3.5 3-2.5 4 3.5" /></Svg>,
  other: <Svg><path d="M6 3.5h8.5L19 8v12.5H6Z" /><path d="M14 3.5V8h5" /></Svg>,
};

function KindIcon({ task }: { task: DownloadTask }) {
  if (task.kind === 'torrent') return <Svg><path d="M6 4v8a6 6 0 0 0 12 0V4" /><path d="M6 8h4M14 8h4" /></Svg>;
  return KIND_ICON[kindOf(task)];
}
