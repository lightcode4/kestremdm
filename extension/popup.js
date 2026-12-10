const BRIDGE_BASE = 'http://127.0.0.1:9420';

const statusBadge = document.getElementById('statusBadge');
const interceptToggle = document.getElementById('interceptToggle');
const overlayToggle = document.getElementById('overlayToggle');
const tokenInput = document.getElementById('tokenInput');
const sendTabBtn = document.getElementById('sendTabBtn');
const feedback = document.getElementById('feedback');
const mediaList = document.getElementById('mediaList');
const mediaEmpty = document.getElementById('mediaEmpty');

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

async function init() {
  const cfg = await chrome.storage.local.get({ interceptEnabled: true, overlayEnabled: true, bridgeToken: '' });
  interceptToggle.checked = cfg.interceptEnabled;
  overlayToggle.checked = cfg.overlayEnabled;
  tokenInput.value = cfg.bridgeToken;

  loadMedia();

  try {
    const resp = await fetch(`${BRIDGE_BASE}/health`);
    if (resp.ok) {
      const data = await resp.json();
      const mb = (data.totalSpeedBps / (1024 * 1024)).toFixed(1);
      statusBadge.textContent = `ONLINE · ${mb} MB/s`;
      statusBadge.className = 'badge ok';
    }
  } catch {
    statusBadge.textContent = 'OFFLINE';
    statusBadge.className = 'badge err';
  }
}

interceptToggle.addEventListener('change', () => {
  chrome.storage.local.set({ interceptEnabled: interceptToggle.checked });
});

overlayToggle.addEventListener('change', () => {
  chrome.storage.local.set({ overlayEnabled: overlayToggle.checked });
});

tokenInput.addEventListener('input', () => {
  chrome.storage.local.set({ bridgeToken: tokenInput.value.trim() });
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
