(function () {
  const host = (location.hostname || '').toLowerCase();
  const isCws =
    host === 'chromewebstore.google.com' ||
    (host === 'chrome.google.com' && (location.pathname || '').startsWith('/webstore'));
  if (!isCws || window !== window.top) return;

  if (window.__edgeyCwsHookInstalled) return;
  window.__edgeyCwsHookInstalled = true;

  const installedIds = new Set();
  const installingIds = new Set();

  const MATCH_LABELS = new Set([
    'add to chrome',
    'add to edge',
    'add to edgey',
    'remove from chrome',
    'remove from edge',
    'remove from edgey',
    'available on chrome',
    'switch to chrome',
    'download chrome',
    'get',
    'install',
    'installing…',
    'installing...',
  ]);

  function extractExtId() {
    const p = location.pathname || '';
    const detailIdx = p.indexOf('/detail/');
    if (detailIdx === -1) return null;
    const m = p.slice(detailIdx).match(/\/([a-p]{32})(?:\/|$)/i);
    return m ? m[1].toLowerCase() : null;
  }

  function send(msg) {
    try {
      if (window.chrome && window.chrome.webview) {
        window.chrome.webview.postMessage(JSON.stringify(msg));
      }
    } catch (_) {}
  }

  function normText(s) {
    return String(s || '').replace(/\s+/g, ' ').trim().toLowerCase();
  }

  function setButtonLabel(btn, text) {
    const walker = document.createTreeWalker(btn, NodeFilter.SHOW_TEXT, null);
    let node;
    let target = null;
    while ((node = walker.nextNode())) {
      if (normText(node.nodeValue).length > 0) {
        target = node;
        break;
      }
    }
    if (target) {
      if (target.nodeValue.trim() !== text) {
        target.nodeValue = text;
      }
    } else {
      const span = btn.querySelector('span');
      if (span) {
        span.textContent = text;
      } else {
        btn.textContent = text;
      }
    }
    btn.setAttribute('aria-label', text);
  }

  function findInstallButton() {
    const existing = document.querySelector('[data-edgey-cws-btn="1"]');
    if (existing && document.contains(existing)) {
      return existing;
    }

    const scope = document.querySelector('main') || document.body;
    if (!scope) return null;

    const candidates = Array.from(
      scope.querySelectorAll('button, [role="button"], a[role="button"]')
    );

    const h1 = scope.querySelector('h1') || document.querySelector('h1');
    let best = null;
    let bestScore = -1;

    for (const el of candidates) {
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 && rect.height === 0) continue;
      const t = normText(el.innerText || el.textContent);
      const aria = normText(el.getAttribute('aria-label'));
      const matched = MATCH_LABELS.has(t) || MATCH_LABELS.has(aria);
      if (!matched) continue;

      let score = 10;
      if (t.includes('chrome') || aria.includes('chrome')) score += 20;
      if (t.includes('edgey') || aria.includes('edgey')) score += 25;
      if (h1 && (h1.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING)) {
        const h1Rect = h1.getBoundingClientRect();
        const dy = Math.abs(rect.top - h1Rect.top);
        if (dy < 260) score += 15;
      }
      if (el.tagName === 'BUTTON') score += 5;
      if (score > bestScore) {
        bestScore = score;
        best = el;
      }
    }
    return best;
  }

  function syncButton() {
    const extId = extractExtId();
    if (!extId) return;

    const btn = findInstallButton();
    if (!btn) return;

    const wasHooked = btn.getAttribute('data-edgey-cws-btn') === '1';
    btn.setAttribute('data-edgey-cws-btn', '1');
    btn.setAttribute('data-edgey-ext-id', extId);

    const isInstalling = installingIds.has(extId);
    const isInstalled = installedIds.has(extId);

    if (isInstalling) {
      setButtonLabel(btn, 'Installing…');
      btn.setAttribute('aria-disabled', 'true');
      btn.disabled = true;
      btn.style.pointerEvents = 'none';
      btn.style.opacity = '0.78';
      btn.style.cursor = 'wait';
    } else {
      const label = isInstalled ? 'Remove from Edgey' : 'Add to Edgey';
      setButtonLabel(btn, label);
      btn.removeAttribute('disabled');
      btn.disabled = false;
      btn.setAttribute('aria-disabled', 'false');
      btn.style.pointerEvents = 'auto';
      btn.style.cursor = 'pointer';
      btn.style.opacity = '1';

      if (!wasHooked || btn.style.backgroundColor === '' || btn.dataset.edgeyStyled === '1') {
        btn.dataset.edgeyStyled = '1';
        if (isInstalled) {
          btn.style.backgroundColor = '#2a2f3a';
          btn.style.color = '#f1f5f9';
          btn.style.border = '1px solid rgba(255,255,255,0.18)';
        } else {
          btn.style.backgroundColor = '#0b57d0';
          btn.style.color = '#ffffff';
          btn.style.border = 'none';
        }
      }
    }
  }

  document.addEventListener(
    'click',
    (e) => {
      const target = e.target && e.target.closest ? e.target.closest('[data-edgey-cws-btn="1"]') : null;
      if (!target) return;
      const extId = target.getAttribute('data-edgey-ext-id') || extractExtId();
      if (!extId) return;

      e.preventDefault();
      e.stopImmediatePropagation();
      e.stopPropagation();

      if (installingIds.has(extId)) return;

      if (installedIds.has(extId)) {
        send({ type: 'extensions_remove', id: extId });
      } else {
        installingIds.add(extId);
        syncButton();
        send({ type: 'extensions_install_cws', input: extId });
      }
    },
    true
  );

  if (window.chrome && window.chrome.webview) {
    window.chrome.webview.addEventListener('message', (ev) => {
      let msg = ev.data;
      if (typeof msg === 'string') {
        try {
          msg = JSON.parse(msg);
        } catch (_) {
          return;
        }
      }
      if (!msg || msg.type !== 'cwsExtensionsState') return;
      installedIds.clear();
      installingIds.clear();
      if (Array.isArray(msg.installedIds)) {
        for (const id of msg.installedIds) {
          if (id) installedIds.add(String(id).toLowerCase());
        }
      }
      if (Array.isArray(msg.installingIds)) {
        for (const id of msg.installingIds) {
          if (id) installingIds.add(String(id).toLowerCase());
        }
      }
      syncButton();
    });
  }

  let syncTimer = 0;
  function scheduleSync() {
    if (syncTimer) return;
    syncTimer = setTimeout(() => {
      syncTimer = 0;
      syncButton();
    }, 80);
  }

  const origPush = history.pushState;
  const origReplace = history.replaceState;
  history.pushState = function () {
    const res = origPush.apply(this, arguments);
    scheduleSync();
    return res;
  };
  history.replaceState = function () {
    const res = origReplace.apply(this, arguments);
    scheduleSync();
    return res;
  };
  window.addEventListener('popstate', scheduleSync);

  if (typeof MutationObserver !== 'undefined') {
    const startObserver = () => {
      const root = document.documentElement || document.body;
      if (!root) return;
      const obs = new MutationObserver(scheduleSync);
      obs.observe(root, { childList: true, subtree: true });
    };
    if (document.documentElement) {
      startObserver();
    } else {
      document.addEventListener('DOMContentLoaded', startObserver);
    }
  }

  document.addEventListener('DOMContentLoaded', () => {
    syncButton();
    send({ type: 'extensions_cws_get_state' });
  });
  window.addEventListener('load', () => {
    syncButton();
    send({ type: 'extensions_cws_get_state' });
  });
  setInterval(syncButton, 1200);
  send({ type: 'extensions_cws_get_state' });
})();
