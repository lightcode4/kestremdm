import { useEffect, useRef, useState, type CSSProperties } from 'react';
import ReactDOM from 'react-dom/client';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { SegmentRibbon, hasRibbon, statusLine } from './MainView';
import { Switch } from './ui';
import { formatEta, formatSpeed, looksLikeStream, progressPct } from './format';
import type { DownloadStatus, DownloadTask, TelemetrySnapshot } from './types';
import './index.css';
import './panel.css';

/* The macOS menu bar drop-down. Its top edge rises in a curve to the icon that opened it;
   src-tauri/src/panel.rs places the window and says where along the card the curve goes. */

const ROWS = 5;
const ORDER: DownloadStatus[] = ['active', 'verifying', 'queued', 'paused', 'failed', 'completed'];

function theme(): 'light' | 'dark' {
  const saved = localStorage.getItem('kestrem.theme');
  if (saved === 'light' || saved === 'dark') return saved;
  return window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
}

function Panel() {
  const [snap, setSnap] = useState<TelemetrySnapshot | null>(null);
  const [open, setOpen] = useState(false);
  const [curve, setCurve] = useState(170);
  const [look, setLook] = useState(theme);
  const [url, setUrl] = useState('');
  const [error, setError] = useState<string | null>(null);
  const card = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);

  const run = (cmd: string, args?: Record<string, unknown>) =>
    invoke(cmd, args).catch((e) => setError(String(e)));

  useEffect(() => {
    invoke<TelemetrySnapshot>('get_snapshot').then(setSnap).catch((e) => setError(String(e)));
    const offs = [
      listen<TelemetrySnapshot>('telemetry:update', (e) => setSnap(e.payload)),
      listen<number>('panel:open', (e) => {
        setCurve(e.payload);
        setLook(theme());
        setError(null);
        setOpen(true);
        field.current?.focus();
      }),
      listen('panel:close', () => setOpen(false)),
    ];
    const esc = (e: KeyboardEvent) => {
      if (e.key === 'Escape') void invoke('panel_close');
    };
    window.addEventListener('keydown', esc);
    return () => {
      window.removeEventListener('keydown', esc);
      offs.forEach((off) => void off.then((fn) => fn()));
    };
  }, []);

  useEffect(() => {
    if (!card.current) return;
    const el = card.current;
    const seen = new ResizeObserver(() => void invoke('panel_fit', { height: el.offsetHeight }));
    seen.observe(el);
    return () => seen.disconnect();
  }, []);

  const all = snap?.downloads ?? [];
  const sorted = [...all].sort(
    (a, b) => ORDER.indexOf(a.status) - ORDER.indexOf(b.status) || b.updatedAt.localeCompare(a.updatedAt)
  );
  const rows = sorted.slice(0, ROWS);
  const count = (s: DownloadStatus) => all.filter((d) => d.status === s).length;
  const active = count('active');
  const paused = all.filter((d) => d.status === 'paused');
  const summary =
    [active && `${active} active`, count('queued') && `${count('queued')} waiting`, paused.length && `${paused.length} paused`]
      .filter(Boolean)
      .join(', ') || 'Nothing downloading';
  const [speed, unit] = formatSpeed(snap?.totalSpeedBps ?? 0).split(' ');

  async function add() {
    const link = url.trim();
    if (!link) return;
    setError(null);
    try {
      // A video needs its quality chosen and a repeat needs a decision: the Add sheet has both.
      if (looksLikeStream(link) || (await invoke('check_duplicate', { url: link }))) {
        await invoke('open_main', { addUrl: link });
      } else {
        await invoke('add_download', {
          req: {
            url: link,
            mirrors: [],
            segments: 16,
            destinationDir: null,
            filename: null,
            formatId: null,
            expectedSha256: null,
            stream: false,
            headers: {},
          },
        });
      }
      setUrl('');
    } catch (e) {
      setError(String(e));
    }
  }

  async function callMode(on: boolean) {
    await run('set_auto_call_mode', { enabled: false });
    await run('set_call_mode', { enabled: on });
  }

  return (
    <div className="pu pn" data-theme={look} data-open={open || undefined} style={{ '--x': `${curve}px` } as CSSProperties}>
      <div className="pn-card" ref={card}>
        <header className="pn-head">
          <p className="pn-speed" data-live={active > 0 || undefined}>
            {speed}
            <small>{unit}</small>
          </p>
          <p className="pn-sum">{summary}</p>
          {active > 0 ? (
            <button className="pn-btn" onClick={() => run('pause_all')}>
              Pause all
            </button>
          ) : (
            paused.length > 0 && (
              <button className="pn-btn" onClick={() => paused.forEach((d) => run('resume_download', { id: d.id }))}>
                Resume all
              </button>
            )
          )}
        </header>

        <form
          className="pn-add"
          onSubmit={(e) => {
            e.preventDefault();
            void add();
          }}
        >
          <input
            ref={field}
            value={url}
            onChange={(e) => setUrl(e.target.value)}
            placeholder="Paste a link to download"
            aria-label="Link to download"
            spellCheck={false}
            autoComplete="off"
          />
          {url.trim() && <button type="submit">Download</button>}
        </form>
        {error && (
          <p className="pn-err" role="alert">
            {error}
          </p>
        )}

        {rows.length > 0 && (
          <ul className="pn-list">
            {rows.map((d) => (
              <Row key={d.id} d={d} run={run} />
            ))}
          </ul>
        )}

        <div className="pn-call">
          <span>
            Call mode
            <small>
              {snap?.autoCallMode && !snap.callMode ? 'Automatic: slows down during calls' : 'Limits downloads to 15 MB/s'}
            </small>
          </span>
          <Switch checked={!!snap?.callMode} onChange={callMode} label="Call mode" />
        </div>

        <footer className="pn-foot">
          <button onClick={() => run('open_main', { addUrl: null })}>
            Open KestremDM
            {all.length > ROWS && <small>{all.length - ROWS} more</small>}
          </button>
          <button onClick={() => run('quit_app')}>Quit</button>
        </footer>
      </div>
      {/* Drawn over the card's top line, so card and curve read as one outline. */}
      <svg className="pn-curve" viewBox="0 0 76 11" width="76" height="11" aria-hidden="true">
        <path className="pn-curve-fill" d="M0 11V9.75C13 9.75 18 7.4 24 4.4C29 1.8 32.5.75 38 .75S47 1.8 52 4.4C58 7.4 63 9.75 76 9.75V11Z" />
        <path className="pn-curve-line" d="M0 9.75C13 9.75 18 7.4 24 4.4C29 1.8 32.5.75 38 .75" />
        <path className="pn-curve-line pn-curve-line--bolt" d="M38 .75C43.5.75 47 1.8 52 4.4C58 7.4 63 9.75 76 9.75" />
      </svg>
    </div>
  );
}

function Row({ d, run }: { d: DownloadTask; run: (cmd: string, args?: Record<string, unknown>) => void }) {
  const status = statusLine(d);
  const pct = progressPct(d);
  const left =
    d.status === 'active' && d.totalBytes && d.speedBps > 0
      ? `${formatEta((d.totalBytes - d.downloadedBytes) / d.speedBps)} left`
      : status.text;
  const act =
    d.status === 'completed'
      ? d.fileExists && { label: 'Show', cmd: 'reveal_in_folder', args: { path: d.destination } }
      : d.status === 'verifying'
        ? null
        : d.status === 'active'
          ? { label: 'Pause', cmd: 'pause_download', args: { id: d.id } }
          : d.status === 'queued'
            ? null
            : { label: d.status === 'failed' ? 'Retry' : 'Resume', cmd: 'resume_download', args: { id: d.id } };
  return (
    <li className="pu-row pn-row" data-status={d.status}>
      <span className="pn-name" title={d.filename}>
        {d.filename}
      </span>
      <span className="pn-state" data-tone={status.tone} title={d.error ?? undefined}>
        {left}
      </span>
      {act && (
        <button className="pn-btn" aria-label={`${act.label} ${d.filename}`} onClick={() => run(act.cmd, act.args)}>
          {act.label}
        </button>
      )}
      {d.status !== 'completed' && d.downloadedBytes > 0 &&
        (hasRibbon(d) ? (
          <SegmentRibbon task={d} />
        ) : (
          <div className="pu-ribbon" aria-hidden="true">
            <i>
              <b style={{ width: `${pct}%` }} />
            </i>
          </div>
        ))}
    </li>
  );
}

const mount = () => ReactDOM.createRoot(document.getElementById('root')!).render(<Panel />);

// `?mock=1` shows the drop-down open against the fake bridge, for design review.
if (new URLSearchParams(window.location.search).get('mock') === '1') {
  import('./mock').then((m) => {
    m.installMockBridge();
    mount();
  });
} else {
  mount();
}
