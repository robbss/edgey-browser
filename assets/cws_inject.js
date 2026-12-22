(function () {
  const host = (location.hostname || '').toLowerCase();
  const isCws =
    host === 'chromewebstore.google.com' ||
    (host === 'chrome.google.com' && (location.pathname || '').startsWith('/webstore'));
  if (!isCws || window !== window.top) return;

  if (window.__edgeyCwsHookInstalled) {
    if (typeof window.__edgeyCwsSync === 'function') {
      window.__edgeyCwsSync();
    }
    return;
  }
  window.__edgeyCwsHookInstalled = true;

  const installedIds = new Set();
  const installingIds = new Set();
  let lastExtId = null;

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

  function isVisible(el) {
    if (!el || !el.isConnected) return false;
    if (typeof el.checkVisibility === 'function') {
      if (!el.checkVisibility({ checkOpacity: false, checkVisibilityCSS: true })) {
        return false;
      }
    }
    const rect = el.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return false;
    let cur = el;
    while (cur && cur.nodeType === 1) {
      if (cur.hasAttribute('hidden') || cur.getAttribute('aria-hidden') === 'true') {
        return false;
      }
      if (typeof getComputedStyle === 'function') {
        const cs = getComputedStyle(cur);
        if (cs.display === 'none' || cs.visibility === 'hidden') return false;
      }
      cur = cur.parentElement;
    }
    return true;
  }

  function setButtonLabel(btn, text) {
    const walker = document.createTreeWalker(btn, NodeFilter.SHOW_TEXT, null);
    let node;
    let matchedNode = null;
    let longestNode = null;
    let longestLen = 0;
    while ((node = walker.nextNode())) {
      const nt = normText(node.nodeValue);
      if (!nt) continue;
      if (
        MATCH_LABELS.has(nt) ||
        nt.includes('chrome') ||
        nt.includes('edgey') ||
        nt.includes('install')
      ) {
        matchedNode = node;
        break;
      }
      if (nt.length > longestLen) {
        longestLen = nt.length;
        longestNode = node;
      }
    }
    const target = matchedNode || longestNode;
    if (target) {
      if (target.nodeValue.trim() !== text) {
        target.nodeValue = text;
      }
    } else {
      const span = btn.querySelector('span');
      if (span) {
        if (span.textContent !== text) span.textContent = text;
      } else if (btn.textContent !== text) {
        btn.textContent = text;
      }
    }
    if (btn.getAttribute('aria-label') !== text) {
      btn.setAttribute('aria-label', text);
    }
  }

  function findBestInScope(scope) {
    if (!scope) return null;
    const candidates = Array.from(
      scope.querySelectorAll('button, [role="button"], a[role="button"]')
    );
    const visH1s = Array.from(scope.querySelectorAll('h1')).filter(isVisible);
    const h1 =
      visH1s[visH1s.length - 1] ||
      Array.from(document.querySelectorAll('h1')).filter(isVisible).pop() ||
      null;

    let best = null;
    let bestScore = -1;
    for (const el of candidates) {
      if (!isVisible(el)) continue;
      const t = normText(el.innerText || el.textContent);
      const aria = normText(el.getAttribute('aria-label'));
      const matched = MATCH_LABELS.has(t) || MATCH_LABELS.has(aria);
      if (!matched) continue;

      const rect = el.getBoundingClientRect();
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

  function findInstallButton(extId) {
    const existingList = Array.from(document.querySelectorAll('[data-edgey-cws-btn="1"]'));
    let activeExisting = null;
    for (const el of existingList) {
      const sameExt = el.getAttribute('data-edgey-ext-id') === extId;
      if (isVisible(el) && sameExt && !activeExisting) {
        activeExisting = el;
      } else {
        el.removeAttribute('data-edgey-cws-btn');
        el.removeAttribute('data-edgey-ext-id');
      }
    }
    if (activeExisting) {
      return activeExisting;
    }

    const visibleMains = Array.from(document.querySelectorAll('main')).filter(isVisible);
    for (let i = visibleMains.length - 1; i >= 0; i--) {
      const hit = findBestInScope(visibleMains[i]);
      if (hit) return hit;
    }
    return findBestInScope(document.body);
  }

  function syncButton() {
    const extId = extractExtId();
    if (!extId) {
      lastExtId = null;
      return;
    }
    if (extId !== lastExtId) {
      lastExtId = extId;
      send({ type: 'extensions_cws_get_state' });
    }

    const btn = findInstallButton(extId);
    if (!btn) return;

    const wasHooked = btn.getAttribute('data-edgey-cws-btn') === '1';
    if (!wasHooked) {
      btn.setAttribute('data-edgey-cws-btn', '1');
    }
    if (btn.getAttribute('data-edgey-ext-id') !== extId) {
      btn.setAttribute('data-edgey-ext-id', extId);
    }

    const isInstalling = installingIds.has(extId);
    const isInstalled = installedIds.has(extId);

    if (isInstalling) {
      setButtonLabel(btn, 'Installing…');
      if (btn.getAttribute('aria-disabled') !== 'true') btn.setAttribute('aria-disabled', 'true');
      if (!btn.disabled) btn.disabled = true;
      if (btn.style.pointerEvents !== 'none') btn.style.pointerEvents = 'none';
      if (btn.style.opacity !== '0.78') btn.style.opacity = '0.78';
      if (btn.style.cursor !== 'wait') btn.style.cursor = 'wait';
    } else {
      const label = isInstalled ? 'Remove from Edgey' : 'Add to Edgey';
      setButtonLabel(btn, label);
      if (btn.hasAttribute('disabled')) btn.removeAttribute('disabled');
      if (btn.disabled) btn.disabled = false;
      if (btn.getAttribute('aria-disabled') !== 'false') btn.setAttribute('aria-disabled', 'false');
      if (btn.style.pointerEvents !== 'auto') btn.style.pointerEvents = 'auto';
      if (btn.style.cursor !== 'pointer') btn.style.cursor = 'pointer';
      if (btn.style.opacity !== '1') btn.style.opacity = '1';

      if (!wasHooked || btn.style.backgroundColor === '' || btn.dataset.edgeyStyled === '1') {
        if (btn.dataset.edgeyStyled !== '1') btn.dataset.edgeyStyled = '1';
        if (isInstalled) {
          if (btn.style.backgroundColor !== 'rgb(42, 47, 58)') btn.style.backgroundColor = '#2a2f3a';
          if (btn.style.color !== 'rgb(241, 245, 249)') btn.style.color = '#f1f5f9';
          btn.style.border = '1px solid rgba(255,255,255,0.18)';
        } else {
          if (btn.style.backgroundColor !== 'rgb(11, 87, 208)') btn.style.backgroundColor = '#0b57d0';
          if (btn.style.color !== 'rgb(255, 255, 255)') btn.style.color = '#ffffff';
          if (btn.style.border !== 'none') btn.style.border = 'none';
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
  if (window.navigation && typeof window.navigation.addEventListener === 'function') {
    window.navigation.addEventListener('navigatesuccess', scheduleSync);
  }

  if (typeof MutationObserver !== 'undefined') {
    const startObserver = () => {
      const root = document.documentElement || document.body;
      if (!root) return;
      const obs = new MutationObserver(scheduleSync);
      obs.observe(root, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ['style', 'class', 'hidden', 'aria-hidden'],
      });
    };
    if (document.documentElement) {
      startObserver();
    } else {
      document.addEventListener('DOMContentLoaded', startObserver);
    }
  }

  window.__edgeyCwsSync = () => {
    syncButton();
    send({ type: 'extensions_cws_get_state' });
  };

  document.addEventListener('DOMContentLoaded', window.__edgeyCwsSync);
  window.addEventListener('load', window.__edgeyCwsSync);
  setInterval(syncButton, 1200);
  if (document.readyState !== 'loading') {
    syncButton();
  }
  send({ type: 'extensions_cws_get_state' });
})();
