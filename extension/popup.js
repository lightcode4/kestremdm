const BRIDGE_BASE = 'http://127.0.0.1:9420';

const statusBadge = document.getElementById('statusBadge');
const interceptToggle = document.getElementById('interceptToggle');
const tokenInput = document.getElementById('tokenInput');
const sendTabBtn = document.getElementById('sendTabBtn');
const feedback = document.getElementById('feedback');

async function init() {
  const cfg = await chrome.storage.local.get({ interceptEnabled: true, bridgeToken: '' });
  interceptToggle.checked = cfg.interceptEnabled;
  tokenInput.value = cfg.bridgeToken;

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
