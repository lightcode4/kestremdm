const BRIDGE_BASE = 'http://127.0.0.1:9420';

async function getConfig() {
  const data = await chrome.storage.local.get({
    interceptEnabled: true,
    bridgeToken: '',
    segments: 16,
  });
  return data;
}

async function getCookieHeader(url) {
  try {
    const cookies = await chrome.cookies.getAll({ url });
    return cookies.map((c) => `${c.name}=${c.value}`).join('; ');
  } catch {
    return '';
  }
}

async function sendToKestrem({ url, filename, referer }) {
  const { bridgeToken, segments } = await getConfig();
  if (!bridgeToken) {
    throw new Error('Missing KestremDM pairing token');
  }
  const cookies = await getCookieHeader(url);
  const resp = await fetch(`${BRIDGE_BASE}/download`, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      'X-Kestrem-Token': bridgeToken,
    },
    body: JSON.stringify({
      url,
      filename: filename || undefined,
      cookies,
      userAgent: navigator.userAgent,
      referer: referer || undefined,
      segments,
    }),
  });
  if (!resp.ok) {
    const text = await resp.text();
    throw new Error(text || `HTTP ${resp.status}`);
  }
  return resp.json();
}

// Intercept browser downloads when enabled and KestremDM is reachable
chrome.downloads.onCreated.addListener(async (item) => {
  const { interceptEnabled, bridgeToken } = await getConfig();
  if (!interceptEnabled || !bridgeToken) return;

  const url = item.finalUrl || item.url;
  if (!url || (!url.startsWith('http://') && !url.startsWith('https://'))) return;

  try {
    // Verify KestremDM is running before cancelling Chrome's download
    const health = await fetch(`${BRIDGE_BASE}/health`);
    if (!health.ok) return;

    const filename = item.filename ? item.filename.split(/[\\/]/).pop() : undefined;
    await sendToKestrem({ url, filename, referer: item.referrer });
    chrome.downloads.cancel(item.id, () => {
      chrome.downloads.erase({ id: item.id });
    });
  } catch (err) {
    console.warn('[KestremDM] Fallback to browser download:', err);
  }
});

chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg.type === 'SEND_URL') {
    sendToKestrem(msg.payload)
      .then((task) => sendResponse({ ok: true, task }))
      .catch((err) => sendResponse({ ok: false, error: err.message }));
    return true;
  }
});
