// KestremDM on-video download button.
// Shows a small "⬇ KestremDM" pill at the top-right of any sizable <video> while the pointer
// is over it. The background worker decides what to download (page via yt-dlp, the file itself,
// or the best stream it saw on the network).
(() => {
  if (window.__kestremOverlay) return;
  window.__kestremOverlay = true;

  const MIN_W = 200;
  const MIN_H = 112;
  const HIDE_DELAY_MS = 1500;

  let enabled = true;
  let currentVideo = null;
  let hideTimer = null;
  let overButton = false;
  let reported = false;
  let busy = false;

  // --- UI (shadow DOM so page CSS can't touch it) ---------------------------------------
  const host = document.createElement('div');
  host.setAttribute('data-kestremdm', '');
  host.style.cssText = 'all:initial;position:fixed;top:0;left:0;width:0;height:0;z-index:2147483647;';
  const root = host.attachShadow({ mode: 'closed' });
  const style = document.createElement('style');
  style.textContent = `
    button {
      position: fixed; display: none; align-items: center; gap: 6px;
      padding: 6px 10px; border: 1px solid rgba(34,211,238,.55); border-radius: 999px;
      background: rgba(9,9,11,.88); color: #f4f4f5; cursor: pointer;
      font: 600 12px/1 ui-monospace, SFMono-Regular, Menlo, monospace; letter-spacing: .02em;
      box-shadow: 0 4px 18px rgba(0,0,0,.45); backdrop-filter: blur(6px);
      transition: background .12s ease, border-color .12s ease, transform .12s ease;
    }
    button:hover { background: #22d3ee; color: #09090b; border-color: #22d3ee; transform: translateY(-1px); }
    button.ok { background: #34d399; color: #09090b; border-color: #34d399; }
    button.err { background: #fb7185; color: #09090b; border-color: #fb7185; }
    .icon { font-size: 13px; }
  `;
  const btn = document.createElement('button');
  btn.type = 'button';
  const icon = document.createElement('span');
  icon.className = 'icon';
  const label = document.createElement('span');
  btn.append(icon, label);
  root.append(style, btn);

  function setButton(text, glyph = '⬇', cls = '') {
    icon.textContent = glyph;
    label.textContent = text;
    btn.className = cls;
  }
  setButton('KestremDM');
  btn.title = 'Download this video with KestremDM';

  function mount() {
    const fs = document.fullscreenElement;
    // A fullscreen <div> player can host the button; a fullscreen bare <video> cannot.
    const parent = fs && fs.tagName !== 'VIDEO' ? fs : document.documentElement;
    if (parent && host.parentNode !== parent) parent.appendChild(host);
  }

  // --- Finding the video under the pointer ------------------------------------------------
  function isCandidate(v) {
    if (!v.isConnected) return null;
    const r = v.getBoundingClientRect();
    if (r.width < MIN_W || r.height < MIN_H) return null;
    const cs = getComputedStyle(v);
    if (cs.visibility === 'hidden' || cs.display === 'none' || Number(cs.opacity) === 0) return null;
    return r;
  }

  function videoAt(x, y) {
    for (const v of document.querySelectorAll('video')) {
      const r = isCandidate(v);
      if (r && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return { v, r };
    }
    return null;
  }

  function place(r) {
    const bw = btn.offsetWidth || 120;
    const top = Math.max(8, r.top + 10);
    const left = Math.min(window.innerWidth - bw - 8, r.right - bw - 10);
    btn.style.top = `${top}px`;
    btn.style.left = `${Math.max(8, left)}px`;
  }

  function show(v, r) {
    if (!enabled) return;
    mount();
    currentVideo = v;
    btn.style.display = 'inline-flex';
    place(r);
    clearTimeout(hideTimer);
    hideTimer = null;
    report();
  }

  function scheduleHide() {
    if (hideTimer || busy) return;
    hideTimer = setTimeout(() => {
      hideTimer = null;
      if (overButton || busy) return;
      btn.style.display = 'none';
      currentVideo = null;
    }, HIDE_DELAY_MS);
  }

  let pending = false;
  let lastX = 0;
  let lastY = 0;
  function onPointer(e) {
    lastX = e.clientX;
    lastY = e.clientY;
    if (pending) return;
    pending = true;
    requestAnimationFrame(() => {
      pending = false;
      const hit = videoAt(lastX, lastY);
      if (hit) show(hit.v, hit.r);
      else if (!overButton) scheduleHide();
    });
  }

  function reposition() {
    if (!currentVideo || btn.style.display === 'none') return;
    const r = isCandidate(currentVideo);
    if (r) place(r);
    else scheduleHide();
  }

  // Tell the background a real video exists (lights the toolbar badge on video sites).
  function report() {
    if (reported) return;
    reported = true;
    try {
      chrome.runtime.sendMessage({ type: 'PAGE_HAS_VIDEO' });
    } catch {}
  }

  // --- Click → send to KestremDM ----------------------------------------------------------
  btn.addEventListener('mouseenter', () => {
    overButton = true;
    clearTimeout(hideTimer);
    hideTimer = null;
  });
  btn.addEventListener('mouseleave', () => {
    overButton = false;
    scheduleHide();
  });

  btn.addEventListener('click', (e) => {
    e.preventDefault();
    e.stopPropagation();
    if (busy) return;
    busy = true;
    const src = currentVideo ? currentVideo.currentSrc || currentVideo.src || '' : '';
    setButton('Sending…', '⏳');

    const done = (text, glyph, cls) => {
      setButton(text, glyph, cls);
      setTimeout(() => {
        busy = false;
        setButton('KestremDM');
        btn.title = 'Download this video with KestremDM';
        scheduleHide();
      }, 2600);
    };

    try {
      chrome.runtime.sendMessage(
        { type: 'DOWNLOAD_VIDEO', videoSrc: src, frameUrl: location.href },
        (res) => {
          if (chrome.runtime.lastError) {
            done('Reload page', '⚠', 'err');
            btn.title = 'The KestremDM extension was updated. Reload this page.';
          } else if (res?.ok) {
            done('Queued', '✓', 'ok');
            btn.title = `Sent ${res.label || 'video'} to KestremDM`;
          } else {
            done('Failed', '⚠', 'err');
            btn.title = res?.error || 'Could not reach KestremDM';
          }
        }
      );
    } catch {
      // Extension context invalidated (extension reloaded while the page stayed open).
      done('Reload page', '⚠', 'err');
    }
  });

  // --- Wiring -----------------------------------------------------------------------------
  document.addEventListener('pointermove', onPointer, { passive: true, capture: true });
  document.addEventListener('scroll', reposition, { passive: true, capture: true });
  window.addEventListener('resize', reposition, { passive: true });
  document.addEventListener('fullscreenchange', () => {
    mount();
    reposition();
  });
  document.addEventListener(
    'play',
    (e) => {
      if (e.target instanceof HTMLVideoElement && isCandidate(e.target)) report();
    },
    true
  );

  try {
    chrome.storage.local.get({ overlayEnabled: true }, (cfg) => {
      enabled = cfg.overlayEnabled !== false;
    });
    chrome.storage.onChanged.addListener((changes, area) => {
      if (area === 'local' && changes.overlayEnabled) {
        enabled = changes.overlayEnabled.newValue !== false;
        if (!enabled) btn.style.display = 'none';
      }
    });
  } catch {}
})();
