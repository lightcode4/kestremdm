const statusBadge = document.getElementById('statusBadge');
const interceptToggle = document.getElementById('interceptToggle');
const overlayToggle = document.getElementById('overlayToggle');
const tokenInput = document.getElementById('tokenInput');
const sendTabBtn = document.getElementById('sendTabBtn');
const feedback = document.getElementById('feedback');
const mediaList = document.getElementById('mediaList');
const mediaEmpty = document.getElementById('mediaEmpty');
const pairBadge = document.getElementById('pairBadge');
const pairHint = document.getElementById('pairHint');
const pairBtn = document.getElementById('pairBtn');
const manualPair = document.getElementById('manualPair');
const routeMode = document.getElementById('routeMode');
const routeUrl = document.getElementById('routeUrl');
const routeHint = document.getElementById('routeHint');

let activeTabId = null;

function formatBytes(n) {
  if (!n) return '';
  const units = ['B', 'KB', 'MB', 'GB'];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${v.toFixed(v >= 10 || i === 0 ? 0 : 1)} ${units[i]}`;
}

function shortName(raw) {
  try {
    const u = new URL(raw);
    const last = u.pathname.split('/').filter(Boolean).pop() || u.hostname;
    return decodeURIComponent(last);
  } catch {
    return raw;
  }
}

const KIND_LABEL = { hls: 'HLS', dash: 'DASH', file: 'FILE', audio: 'AUDIO' };

function mediaRow({ kind, kindClass, name, sub, title, onDownload }) {
  const li = document.createElement('li');
  const k = document.createElement('span');
  k.className = `kind ${kindClass || ''}`;
  k.textContent = kind;
  const meta = document.createElement('div');
  meta.className = 'meta';
  const n = document.createElement('div');
  n.className = 'name';
  n.textContent = name;
  n.title = title || name;
  const s = document.createElement('div');
  s.className = 'sub';
  s.textContent = sub;
  meta.append(n, s);
  const b = document.createElement('button');
  b.type = 'button';
  b.textContent = '⬇';
  b.title = 'Download with KestremDM';
  b.addEventListener('click', async () => {
    b.disabled = true;
    b.textContent = '…';
    const res = await onDownload();
    b.textContent = res?.ok ? '✓' : '⚠';
    feedback.textContent = res?.ok
      ? `Queued: ${res.task?.filename || name}`
      : `Error: ${res?.error || 'Could not reach KestremDM'}`;
  });
  li.append(k, meta, b);
  return li;
}

function send(message) {
  return new Promise((resolve) => chrome.runtime.sendMessage(message, resolve));
}

async function loadMedia() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (!tab) return;
  activeTabId = tab.id;
  const res = await send({ type: 'GET_MEDIA', tabId: tab.id });
  mediaList.replaceChildren();
  if (!res?.ok) return;

  if (res.pageEntry) {
    mediaList.append(
      mediaRow({
        kind: 'PAGE',
        kindClass: 'page',
        name: res.title || shortName(res.pageUrl),
        sub: 'Best quality via yt-dlp',
        title: res.pageUrl,
        onDownload: () => send({ type: 'DOWNLOAD_MEDIA', tabId: activeTabId, url: 'page' }),
      })
    );
  }

  for (const it of res.items) {
    const parts = [];
    if (it.kind === 'hls') parts.push(it.master ? 'Adaptive stream (all qualities)' : 'Stream playlist');
    if (it.kind === 'dash') parts.push('Adaptive stream');
    if (it.size) parts.push(formatBytes(it.size));
    if (it.mime && (it.kind === 'file' || it.kind === 'audio')) parts.push(it.mime);
    try {
      parts.push(new URL(it.url).hostname);
    } catch {}
    mediaList.append(
      mediaRow({
        kind: KIND_LABEL[it.kind] || it.kind.toUpperCase(),
        kindClass: it.kind === 'audio' ? 'audio' : '',
        name: shortName(it.url),
        sub: parts.join(' · '),
        title: it.url,
        onDownload: () => send({ type: 'DOWNLOAD_MEDIA', tabId: activeTabId, url: it.url }),
      })
    );
  }

  mediaEmpty.style.display = mediaList.children.length ? 'none' : 'block';
}

async function refreshPairing() {
  const st = await send({ type: 'PAIR_STATUS' });
  const cfg = await chrome.storage.local.get({ bridgeToken: '' });
  tokenInput.value = cfg.bridgeToken;
  if (st?.ok && st.paired) {
    pairBadge.textContent = st.pairedVia === 'native' ? 'PAIRED · AUTO' : 'PAIRED · MANUAL';
    pairBadge.className = 'badge ok';
    pairHint.textContent = '';
    pairBtn.hidden = st.pairedVia === 'native';
    manualPair.open = false;
  } else {
    pairBadge.textContent = 'NOT PAIRED';
    pairBadge.className = 'badge err';
    pairHint.textContent = 'Open the KestremDM app once, then click Pair automatically.';
    pairBtn.hidden = false;
  }
}

async function refreshStatus() {
  const { bridgePort } = await chrome.storage.local.get({ bridgePort: 9420 });
  try {
    // Through the native host: Chrome refuses a direct fetch from an extension page to
    // 127.0.0.1 (Local Network Access, "unknown address space").
    const res = await chrome.runtime.sendNativeMessage('dev.kestremdm.host', {
      type: 'bridge',
      method: 'GET',
      path: '/health',
    });
    if (!res?.ok || res.status !== 200) throw new Error(res?.error || 'offline');
    const data = res.body || {};
    const mb = (data.totalSpeedBps / (1024 * 1024)).toFixed(1);
    statusBadge.textContent = `ONLINE · ${mb} MB/s`;
    statusBadge.className = 'badge ok';
  } catch {
    statusBadge.textContent = 'OFFLINE';
    statusBadge.className = 'badge err';
  }
}

/**
 * Same rule the engine enforces, so a value that cannot be used is refused here
 * rather than silently dropped and reported as a failed download later.
 */
const ROUTE_RE = /^(https?:\/\/|socks5h?:\/\/|socks4:\/\/)/i;

function paintRoute() {
  const custom = routeMode.value === 'custom';
  routeUrl.style.display = custom ? 'block' : 'none';
  const value = routeUrl.value.trim();
  if (!custom) {
    routeHint.textContent =
      routeMode.value === 'direct'
        ? 'These downloads ignore KestremDM\'s proxy, even when one is set.'
        : 'Follows whatever KestremDM has in Settings.';
    routeUrl.removeAttribute('aria-invalid');
    return;
  }
  if (!value) {
    routeHint.textContent = 'Needs a full address, e.g. socks5h://host:1080';
  } else if (!ROUTE_RE.test(value)) {
    routeHint.textContent = 'That is not a proxy address — use http://, socks5:// or socks5h://';
    routeUrl.setAttribute('aria-invalid', 'true');
  } else {
    routeHint.textContent = 'Every download sent from this browser goes through it.';
    routeUrl.removeAttribute('aria-invalid');
  }
}

async function loadRoute() {
  const cfg = await chrome.storage.local.get({ routeMode: 'settings', routeUrl: '' });
  routeMode.value = cfg.routeMode;
  routeUrl.value = cfg.routeUrl;
  paintRoute();
}

routeMode.addEventListener('change', () => {
  chrome.storage.local.set({ routeMode: routeMode.value });
  paintRoute();
});

// Saved on blur rather than on every keystroke: a half-typed URL should not be
// what the next download uses.
routeUrl.addEventListener('blur', () => {
  chrome.storage.local.set({ routeUrl: routeUrl.value.trim() });
  paintRoute();
});

async function init() {
  const cfg = await chrome.storage.local.get({ interceptEnabled: true, overlayEnabled: true });
  interceptToggle.checked = cfg.interceptEnabled;
  overlayToggle.checked = cfg.overlayEnabled;
  loadRoute();

  loadMedia();
  await refreshPairing();
  refreshStatus();
}

pairBtn.addEventListener('click', async () => {
  pairBtn.disabled = true;
  pairBtn.textContent = 'Pairing…';
  const res = await send({ type: 'AUTO_PAIR' });
  pairBtn.disabled = false;
  pairBtn.textContent = 'Pair automatically';
  feedback.textContent = res?.ok
    ? res.running
      ? 'Paired with KestremDM.'
      : 'Paired. KestremDM is not running right now; open it to start downloading.'
    : `Pairing failed: ${res?.error || 'unknown error'}`;
  await refreshPairing();
  refreshStatus();
});

interceptToggle.addEventListener('change', () => {
  chrome.storage.local.set({ interceptEnabled: interceptToggle.checked });
});

overlayToggle.addEventListener('change', () => {
  chrome.storage.local.set({ overlayEnabled: overlayToggle.checked });
});

tokenInput.addEventListener('input', () => {
  const token = tokenInput.value.trim();
  chrome.storage.local.set({ bridgeToken: token, pairedVia: token ? 'manual' : '' });
});

sendTabBtn.addEventListener('click', async () => {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (!tab?.url) return;
  feedback.textContent = 'Sending to KestremDM...';
  chrome.runtime.sendMessage(
    { type: 'SEND_URL', payload: { url: tab.url, referer: tab.url } },
    (res) => {
      if (res?.ok) {
        feedback.textContent = `Queued: ${res.task.filename}`;
      } else {
        feedback.textContent = `Error: ${res?.error || 'Could not reach KestremDM'}`;
      }
    }
  );
});

init();
