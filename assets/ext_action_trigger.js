(() => {
  'use strict';

  const params = new URLSearchParams(location.search);
  const extId = params.get('extId') || (location.hostname || '');

  function post(msg) {
    try {
      if (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function') {
        window.chrome.webview.postMessage(JSON.stringify(msg));
      }
    } catch (_) {}
  }

  function cleanup() {
    setTimeout(() => {
      try {
        location.replace('about:blank');
      } catch (_) {}
    }, 150);
  }

  function trigger() {
    let settled = false;
    const finish = (handled) => {
      if (settled) return;
      settled = true;
      if (!handled) {
        post({ type: 'ext_action_fallback', extId });
      }
      cleanup();
    };

    const timer = setTimeout(() => finish(false), 400);

    try {
      if (!chrome || !chrome.runtime || typeof chrome.runtime.sendMessage !== 'function') {
        clearTimeout(timer);
        finish(false);
        return;
      }
      const msg = {
        __edgeyInternal: 'actionClicked',
        ctx: window.__edgeyActiveTabContext || null,
      };
      chrome.runtime.sendMessage(msg, (resp) => {
        clearTimeout(timer);
        if (chrome.runtime.lastError) {
          finish(false);
          return;
        }
        finish(!!(resp && resp.handled));
      });
    } catch (_) {
      clearTimeout(timer);
      finish(false);
    }
  }

  window.__edgeyTriggerActionClick = trigger;

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', () => setTimeout(trigger, 0), { once: true });
  } else {
    setTimeout(trigger, 0);
  }
})();
