const NATIVE_HOST = 'dev.kestremdm.host';
const DEFAULT_BRIDGE_PORT = 9420;

// ---------------------------------------------------------------------------
// Config + pairing + bridge
// ---------------------------------------------------------------------------

async function getConfig() {
  return chrome.storage.local.get({
    interceptEnabled: true,
    overlayEnabled: true,
    bridgeToken: '',
    bridgePort: DEFAULT_BRIDGE_PORT,
    pairedVia: '', // 'native' (automatic) or 'manual' (pasted token)
    segments: 16,
  });
}

function bridgeBase(cfg) {
  return `http://127.0.0.1:${cfg.bridgePort || DEFAULT_BRIDGE_PORT}`;
}

/**
 * Every bridge call goes through the native-messaging host, never through fetch().
 * Chrome's Local Network Access check refuses an extension service worker reaching
 * 127.0.0.1 — "Permission was denied for this request to access the `unknown` address
 * space" — and no manifest permission lifts it, so the host process (a plain app, not a
 * web origin) does the HTTP hop for us. Resolves to { status, body }, body already parsed.
 */
async function bridgeCall(method, path, body) {
  let res;
  try {
    res = await chrome.runtime.sendNativeMessage(NATIVE_HOST, {
      type: 'bridge',
      method,
      path,
      body: body ?? null,
    });
  } catch (err) {
    throw new Error('KestremDM is not running');
  }
  if (!res || res.ok === false) throw new Error(res?.error || 'KestremDM is not running');
  return { status: res.status, body: res.body };
}

/**
 * Ask the KestremDM app (through Chrome's native-messaging host) for the bridge token.
 * Resolves to { token, port, running } or { error, notInstalled }.
 */
async function autoPair() {
  let res;
  try {
    res = await chrome.runtime.sendNativeMessage(NATIVE_HOST, { type: 'pair' });
  } catch (err) {
    // "Specified native messaging host not found." → app not installed / never opened.
    return { error: 'KestremDM app not found. Install it and open it once.', notInstalled: true, detail: err?.message };
  }
  if (res?.ok && res.token) {
    const port = Number(res.bridgePort) || DEFAULT_BRIDGE_PORT;
    await chrome.storage.local.set({ bridgeToken: res.token, bridgePort: port, pairedVia: 'native' });
    return { token: res.token, port, running: Boolean(res.running) };
  }
  return { error: res?.error || 'Automatic pairing failed' };
}

/** The stored token, pairing automatically first if there is none. */
async function ensurePaired() {
  const cfg = await getConfig();
  if (cfg.bridgeToken) return cfg;
  const paired = await autoPair();
  if (paired.token) return getConfig();
  throw new Error(
    paired.notInstalled
      ? 'Not paired: install KestremDM and open it once, or paste the token in the extension popup'
      : `Not paired: ${paired.error}`
  );
}

async function getCookieHeader(url) {
  try {
    const cookies = await chrome.cookies.getAll({ url });
    return cookies.map((c) => `${c.name}=${c.value}`).join('; ');
  } catch {
    return '';
  }
}

async function postDownload(cfg, payload) {
  return await bridgeCall('POST', '/download', payload);
}

/**
 * The route this browser sends downloads on. `null` means "whatever KestremDM's
 * Settings say", which is the default and the only value that follows the app's
 * own configuration — the other two override it for everything sent from here.
 */
async function routeForDownloads() {
  const { routeMode, routeUrl } = await chrome.storage.local.get({
    routeMode: 'settings',
    routeUrl: '',
  });
  if (routeMode === 'direct') return 'direct';
  if (routeMode === 'custom') {
    const url = String(routeUrl || '').trim();
    return url || null;
  }
  return null;
}

async function sendToKestrem({ url, filename, referer, stream }) {
  let cfg = await ensurePaired();
  const payload = {
    url,
    filename: filename || undefined,
    cookies: await getCookieHeader(url),
    userAgent: navigator.userAgent,
    referer: referer || undefined,
    segments: cfg.segments,
    // Page-first hosts are pages, not files: fetching the URL would hand us the HTML.
    // Deciding here means the popup's "send this tab" and the overlay agree without
    // either caller having to know the host list.
    stream: Boolean(stream) || isPageFirst(url),
    proxy: (await routeForDownloads()) || undefined,
  };
  let resp = await postDownload(cfg, payload);

  // Token rejected (app data reset, or a stale pasted token): re-pair once and retry.
  if (resp.status === 401) {
    const paired = await autoPair();
    if (paired.token) {
      cfg = await getConfig();
      resp = await postDownload(cfg, payload);
    }
  }

  if (resp.status >= 400) {
    const parsed = resp.body;
    const msg = (parsed && typeof parsed === 'object' && parsed.error) || `HTTP ${resp.status}`;
    throw new Error(msg);
  }
  return resp.body;
}

// Pair as soon as the extension is installed or the browser starts.
async function pairIfNeeded() {
  const cfg = await getConfig();
  if (!cfg.bridgeToken) await autoPair();
}
chrome.runtime.onInstalled.addListener(() => {
  pairIfNeeded();
});
chrome.runtime.onStartup.addListener(() => {
  pairIfNeeded();
});

// ---------------------------------------------------------------------------
// Media detection
// ---------------------------------------------------------------------------

// Sites yt-dlp extracts best from the page URL itself (best quality, audio merged, real title).
// Every site here is on the list because yt-dlp has a named extractor for it; a
// page URL from these hosts is handed to yt-dlp instead of being fetched as a file.
const PAGE_FIRST_HOSTS = [
  // Video, long form
  'youtube.com', 'youtu.be', 'youtube-nocookie.com', 'vimeo.com', 'twitch.tv',
  'dailymotion.com', 'streamable.com', 'rumble.com', 'odysee.com', 'bitchute.com',
  'kick.com', 'nicovideo.jp', 'youku.com', 'iqiyi.com', 'v.qq.com', 'ixigua.com',
  'bilibili.com', 'b23.tv', 'acfun.cn',
  // Short form / social
  'tiktok.com', 'douyin.com', 'iesdouyin.com', 'kuaishou.com', 'twitter.com', 'x.com',
  'threads.net', 'threads.com', 'instagram.com', 'facebook.com', 'fb.watch',
  'reddit.com', 'redd.it', 'tumblr.com', 'pinterest.com', 'snapchat.com',
  'linkedin.com', 'vk.com', 'ok.ru', 'weibo.com', 't.me', 'telegram.me',
  'xiaohongshu.com', 'xhslink.com', 'zhihu.com',
  // Audio
  'soundcloud.com', 'bandcamp.com', 'mixcloud.com', 'audiomack.com',
];
// CDN hosts whose raw media URLs are useless on their own (split audio/video, expiring ranges).
const IGNORED_MEDIA_HOSTS = ['googlevideo.com', 'fbcdn.net', 'cdninstagram.com'];

const FILE_EXT = /\.(mp4|m4v|webm|mov|mkv|flv|ogv|mp3|m4a|ogg|opus|wav|flac)$/i;
const HLS_EXT = /\.m3u8$/i;
const DASH_EXT = /\.mpd$/i;
const SEGMENT_EXT = /\.(ts|m4s|cmfv|cmfa)$/i;
const MIN_FILE_BYTES = 300 * 1024; // skip thumbnails-as-video, ad pings, UI sounds
const MAX_ITEMS_PER_TAB = 30;

function hostMatches(host, list) {
  const h = (host || '').toLowerCase();
  return list.some((d) => h === d || h.endsWith(`.${d}`));
}

function safeUrl(raw) {
  try {
    return new URL(raw);
  } catch {
    return null;
  }
}

function isPageFirst(raw) {
  const u = safeUrl(raw);
  return Boolean(u && /^https?:$/.test(u.protocol) && hostMatches(u.hostname, PAGE_FIRST_HOSTS));
}

function header(headers, name) {
  const h = (headers || []).find((x) => x.name.toLowerCase() === name);
  return h ? h.value : '';
}

/** Classify a network response as downloadable media, or null. */
function classify(url, responseHeaders) {
  const u = safeUrl(url);
  if (!u || !/^https?:$/.test(u.protocol)) return null;
  if (hostMatches(u.hostname, IGNORED_MEDIA_HOSTS)) return null;

  const path = u.pathname;
  const mime = header(responseHeaders, 'content-type').split(';')[0].trim().toLowerCase();

  if (SEGMENT_EXT.test(path) || mime === 'video/mp2t' || mime === 'video/iso.segment') return null;

  if (HLS_EXT.test(path) || /mpegurl/.test(mime)) return { kind: 'hls', mime };
  if (DASH_EXT.test(path) || mime === 'application/dash+xml') return { kind: 'dash', mime };

  if (FILE_EXT.test(path) || mime.startsWith('video/') || mime.startsWith('audio/')) {
    // Content-Range "bytes 0-1023/123456" carries the full size for ranged media requests.
    const range = header(responseHeaders, 'content-range');
    const total = range.includes('/') ? Number(range.split('/').pop()) : NaN;
    const len = Number(header(responseHeaders, 'content-length'));
    const size = Number.isFinite(total) && total > 0 ? total : Number.isFinite(len) && len > 0 ? len : null;
    if (size !== null && size < MIN_FILE_BYTES) return null;
    return { kind: mime.startsWith('audio/') || /\.(mp3|m4a|ogg|opus|wav|flac)$/i.test(path) ? 'audio' : 'file', mime, size };
  }
  return null;
}

// Per-tab detections, mirrored to storage.session so they survive service-worker restarts.
const tabs = new Map();

async function getTab(tabId) {
  if (tabs.has(tabId)) return tabs.get(tabId);
  const key = `tab:${tabId}`;
  const stored = (await chrome.storage.session.get(key))[key];
  const state = stored || { pageUrl: '', hasVideo: false, items: [], suppressed: [] };
  tabs.set(tabId, state);
  return state;
}

async function saveTab(tabId) {
  const state = tabs.get(tabId);
  if (!state) return;
  await chrome.storage.session.set({ [`tab:${tabId}`]: state });
  updateBadge(tabId, state);
}

function downloadableCount(state) {
  const pageEntry = state.hasVideo && isPageFirst(state.pageUrl) ? 1 : 0;
  return state.items.length + pageEntry;
}

function updateBadge(tabId, state) {
  const n = downloadableCount(state);
  chrome.action.setBadgeBackgroundColor({ tabId, color: '#22d3ee' }).catch(() => {});
  chrome.action.setBadgeTextColor?.({ tabId, color: '#09090b' })?.catch?.(() => {});
  chrome.action.setBadgeText({ tabId, text: n ? String(n) : '' }).catch(() => {});
}

function resetTab(tabId, pageUrl) {
  tabs.set(tabId, { pageUrl, hasVideo: false, items: [], suppressed: [] });
  return saveTab(tabId);
}

function stripHash(raw) {
  return (raw || '').split('#')[0];
}

/** Fetch an HLS playlist once: a master playlist lists variants we then hide from the list. */
async function inspectHls(tabId, url) {
  try {
    const resp = await fetch(url, { credentials: 'include' });
    if (!resp.ok) return;
    const text = (await resp.text()).slice(0, 256 * 1024);
    if (!text.includes('#EXT-X-STREAM-INF')) return;

    const variants = [];
    const lines = text.split(/\r?\n/);
    for (let i = 0; i < lines.length; i += 1) {
      if (lines[i].startsWith('#EXT-X-STREAM-INF') || lines[i].startsWith('#EXT-X-MEDIA')) {
        const uriAttr = lines[i].match(/URI="([^"]+)"/);
        if (uriAttr) variants.push(new URL(uriAttr[1], url).href);
        const next = lines[i + 1];
        if (lines[i].startsWith('#EXT-X-STREAM-INF') && next && !next.startsWith('#')) {
          variants.push(new URL(next.trim(), url).href);
        }
      }
    }

    const state = await getTab(tabId);
    const item = state.items.find((it) => it.url === url);
    if (item) item.master = true;
    state.suppressed = [...new Set([...state.suppressed, ...variants])].slice(-200);
    state.items = state.items.filter((it) => !state.suppressed.includes(it.url));
    await saveTab(tabId);
  } catch {
    // Unreachable or not text: keep it listed as-is.
  }
}

chrome.webRequest.onHeadersReceived.addListener(
  (details) => {
    if (details.tabId < 0 || details.statusCode < 200 || details.statusCode >= 300) return;
    const media = classify(details.url, details.responseHeaders);
    if (!media) return;

    (async () => {
      const state = await getTab(details.tabId);
      if (state.suppressed.includes(details.url)) return;
      const existing = state.items.find((it) => it.url === details.url);
      if (existing) {
        if (media.size && !existing.size) {
          existing.size = media.size;
          await saveTab(details.tabId);
        }
        return;
      }
      state.items.push({ url: details.url, kind: media.kind, mime: media.mime, size: media.size || null, master: false });
      if (state.items.length > MAX_ITEMS_PER_TAB) state.items.shift();
      await saveTab(details.tabId);
      if (media.kind === 'hls') inspectHls(details.tabId, details.url);
    })();
  },
  { urls: ['http://*/*', 'https://*/*'], types: ['media', 'xmlhttprequest', 'other'] },
  ['responseHeaders']
);

chrome.tabs.onUpdated.addListener(async (tabId, changeInfo) => {
  if (!changeInfo.url) return;
  const state = await getTab(tabId);
  if (stripHash(state.pageUrl) !== stripHash(changeInfo.url)) {
    await resetTab(tabId, changeInfo.url);
  }
});

chrome.tabs.onRemoved.addListener((tabId) => {
  tabs.delete(tabId);
  chrome.storage.session.remove(`tab:${tabId}`);
});

// ---------------------------------------------------------------------------
// Choosing what to send
// ---------------------------------------------------------------------------

function titleToFilename(title, ext) {
  const clean = (title || '')
    .replace(/\s*[-|·–—]\s*(YouTube|Vimeo|Twitch)\s*$/i, '')
    .replace(/[\\/:*?"<>|\u0000-\u001f]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 150);
  return clean ? `${clean}.${ext}` : undefined;
}

function extFromUrl(raw, fallback) {
  const m = (safeUrl(raw)?.pathname || '').match(/\.([a-z0-9]{2,5})$/i);
  return m ? m[1].toLowerCase() : fallback;
}

function rankItem(it) {
  if (it.kind === 'hls') return it.master ? 0 : 1;
  if (it.kind === 'dash') return 2;
  if (it.kind === 'file') return 3;
  return 4; // audio
}

function bestItem(items) {
  return [...items].sort((a, b) => rankItem(a) - rankItem(b) || (b.size || 0) - (a.size || 0))[0];
}

/** Turn a detected item (or the page) into a bridge request. */
function requestFor(item, { pageUrl, title }) {
  if (item.kind === 'hls' || item.kind === 'dash') {
    return { url: item.url, stream: true, referer: pageUrl, filename: titleToFilename(title, 'mp4') };
  }
  const fallbackExt = item.kind === 'audio' ? 'mp3' : 'mp4';
  return { url: item.url, stream: false, referer: pageUrl, filename: titleToFilename(title, extFromUrl(item.url, fallbackExt)) };
}

/**
 * Decide what the on-video button downloads:
 * known video site (frame or tab) → page URL via yt-dlp; a real file `src` → that file;
 * otherwise the best detected stream; otherwise let yt-dlp try the page itself.
 */
async function resolveVideoRequest({ tabId, tabUrl, tabTitle, frameUrl, videoSrc }) {
  if (frameUrl && frameUrl !== tabUrl && isPageFirst(frameUrl)) {
    return { url: frameUrl, stream: true, referer: tabUrl, label: 'video (via yt-dlp)' };
  }
  if (isPageFirst(tabUrl)) {
    return { url: tabUrl, stream: true, referer: tabUrl, label: 'video (via yt-dlp)' };
  }

  const src = safeUrl(videoSrc);
  if (src && /^https?:$/.test(src.protocol)) {
    if (HLS_EXT.test(src.pathname) || DASH_EXT.test(src.pathname)) {
      return { ...requestFor({ url: src.href, kind: 'hls' }, { pageUrl: tabUrl, title: tabTitle }), label: 'stream' };
    }
    return { ...requestFor({ url: src.href, kind: 'file' }, { pageUrl: tabUrl, title: tabTitle }), label: 'video file' };
  }

  const state = await getTab(tabId);
  const best = bestItem(state.items);
  if (best) {
    return { ...requestFor(best, { pageUrl: tabUrl, title: tabTitle }), label: best.kind === 'file' ? 'video file' : 'stream' };
  }
  return { url: tabUrl, stream: true, referer: tabUrl, label: 'page (via yt-dlp)' };
}

// ---------------------------------------------------------------------------
// Download interception (existing behavior)
// ---------------------------------------------------------------------------

chrome.downloads.onCreated.addListener(async (item) => {
  const { interceptEnabled } = await getConfig();
  if (!interceptEnabled) return;
  let cfg;
  try {
    cfg = await ensurePaired();
  } catch {
    return; // Not paired: let the browser handle it.
  }

  const url = item.finalUrl || item.url;
  if (!url || (!url.startsWith('http://') && !url.startsWith('https://'))) return;

  try {
    // Verify KestremDM is running before cancelling Chrome's download
    const health = await bridgeCall('GET', '/health');
    if (health.status !== 200) return;

    const filename = item.filename ? item.filename.split(/[\\/]/).pop() : undefined;
    await sendToKestrem({ url, filename, referer: item.referrer });
    chrome.downloads.cancel(item.id, () => {
      chrome.downloads.erase({ id: item.id });
    });
  } catch (err) {
    console.warn('[KestremDM] Fallback to browser download:', err);
  }
});

// ---------------------------------------------------------------------------
// Messages from the popup and the on-video button
// ---------------------------------------------------------------------------

function reply(promise, sendResponse) {
  promise
    .then((data) => sendResponse({ ok: true, ...data }))
    .catch((err) => sendResponse({ ok: false, error: err.message }));
  return true;
}

chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  switch (msg?.type) {
    case 'PAIR_STATUS':
      return reply(
        (async () => {
          const cfg = await getConfig();
          let running = false;
          try {
            running = (await bridgeCall('GET', '/health')).status === 200;
          } catch {}
          return { paired: Boolean(cfg.bridgeToken), pairedVia: cfg.pairedVia, port: cfg.bridgePort, running };
        })(),
        sendResponse
      );

    case 'AUTO_PAIR':
      return reply(
        autoPair().then((r) => {
          if (!r.token) throw new Error(r.error);
          return { running: r.running };
        }),
        sendResponse
      );

    case 'SEND_URL':
      return reply(sendToKestrem(msg.payload).then((task) => ({ task })), sendResponse);

    case 'PAGE_HAS_VIDEO': {
      const tabId = sender.tab?.id;
      if (tabId === undefined) return false;
      getTab(tabId).then(async (state) => {
        if (!state.pageUrl) state.pageUrl = sender.tab.url || '';
        if (!state.hasVideo) {
          state.hasVideo = true;
          await saveTab(tabId);
        }
      });
      return false;
    }

    case 'DOWNLOAD_VIDEO': {
      const tab = sender.tab;
      if (!tab) return false;
      return reply(
        (async () => {
          const req = await resolveVideoRequest({
            tabId: tab.id,
            tabUrl: tab.url,
            tabTitle: tab.title,
            frameUrl: msg.frameUrl,
            videoSrc: msg.videoSrc,
          });
          const task = await sendToKestrem(req);
          return { task, label: req.label };
        })(),
        sendResponse
      );
    }

    case 'GET_MEDIA':
      return reply(
        (async () => {
          const tab = await chrome.tabs.get(msg.tabId);
          const state = await getTab(msg.tabId);
          const items = [...state.items].sort((a, b) => rankItem(a) - rankItem(b) || (b.size || 0) - (a.size || 0));
          return {
            pageUrl: tab.url,
            title: tab.title,
            pageEntry: isPageFirst(tab.url) && (state.hasVideo || state.items.length > 0),
            items,
          };
        })(),
        sendResponse
      );

    case 'DOWNLOAD_MEDIA':
      return reply(
        (async () => {
          const tab = await chrome.tabs.get(msg.tabId);
          const req =
            msg.url === 'page'
              ? { url: tab.url, stream: true, referer: tab.url }
              : requestFor(
                  (await getTab(msg.tabId)).items.find((it) => it.url === msg.url) || { url: msg.url, kind: 'file' },
                  { pageUrl: tab.url, title: tab.title }
                );
          const task = await sendToKestrem(req);
          return { task };
        })(),
        sendResponse
      );

    default:
      return false;
  }
});
