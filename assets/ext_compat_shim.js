(() => {
  'use strict';

  const g = typeof globalThis !== 'undefined' ? globalThis : self;
  if (g.__edgeyExtShimInstalled) {
    if (typeof g.__edgeyPushActiveTabContext === 'function' && g.__edgeyActiveTabContext) {
      g.__edgeyPushActiveTabContext();
    }
    return;
  }
  g.__edgeyExtShimInstalled = true;

  const isWindowCtx = typeof window !== 'undefined' && typeof document !== 'undefined';
  const hasWebViewBridge = () =>
    isWindowCtx &&
    !!(window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function');

  const rawChrome = g.chrome;
  if (!rawChrome) return;

  const WINDOW_ID_CURRENT = -2;
  const TRIGGER_SUFFIX = '/edgey_action_trigger.html';

  let cachedState = {
    ctx: isWindowCtx && g.__edgeyActiveTabContext ? g.__edgeyActiveTabContext : null,
    activeTabId: null,
    activeWindowId: null,
    popupTabId: null,
    popupWindowId: null,
  };

  let initSyncPromise = null;
  let storageLoaded = false;

  const nativeTabs = rawChrome.tabs || null;
  const nativeWindows = rawChrome.windows || null;
  const nativeRuntime = rawChrome.runtime || null;
  const nativeStorage = rawChrome.storage || null;

  const origTabsQuery = nativeTabs && typeof nativeTabs.query === 'function'
    ? nativeTabs.query.bind(nativeTabs)
    : null;
  const origTabsGetCurrent = nativeTabs && typeof nativeTabs.getCurrent === 'function'
    ? nativeTabs.getCurrent.bind(nativeTabs)
    : null;
  const origTabsCaptureVisibleTab = nativeTabs && typeof nativeTabs.captureVisibleTab === 'function'
    ? nativeTabs.captureVisibleTab.bind(nativeTabs)
    : null;
  const origTabsReload = nativeTabs && typeof nativeTabs.reload === 'function'
    ? nativeTabs.reload.bind(nativeTabs)
    : null;
  const origTabsUpdate = nativeTabs && typeof nativeTabs.update === 'function'
    ? nativeTabs.update.bind(nativeTabs)
    : null;
  const origTabsGoBack = nativeTabs && typeof nativeTabs.goBack === 'function'
    ? nativeTabs.goBack.bind(nativeTabs)
    : null;
  const origTabsGoForward = nativeTabs && typeof nativeTabs.goForward === 'function'
    ? nativeTabs.goForward.bind(nativeTabs)
    : null;
  const origTabsGetZoom = nativeTabs && typeof nativeTabs.getZoom === 'function'
    ? nativeTabs.getZoom.bind(nativeTabs)
    : null;
  const origTabsSetZoom = nativeTabs && typeof nativeTabs.setZoom === 'function'
    ? nativeTabs.setZoom.bind(nativeTabs)
    : null;
  const origTabsExecuteScript = nativeTabs && typeof nativeTabs.executeScript === 'function'
    ? nativeTabs.executeScript.bind(nativeTabs)
    : null;
  const origTabsInsertCSS = nativeTabs && typeof nativeTabs.insertCSS === 'function'
    ? nativeTabs.insertCSS.bind(nativeTabs)
    : null;
  const origTabsCreate = nativeTabs && typeof nativeTabs.create === 'function'
    ? nativeTabs.create.bind(nativeTabs)
    : null;

  const origWindowsGetCurrent = nativeWindows && typeof nativeWindows.getCurrent === 'function'
    ? nativeWindows.getCurrent.bind(nativeWindows)
    : null;
  const origWindowsGetLastFocused = nativeWindows && typeof nativeWindows.getLastFocused === 'function'
    ? nativeWindows.getLastFocused.bind(nativeWindows)
    : null;

  const origRuntimeSendMessage = nativeRuntime && typeof nativeRuntime.sendMessage === 'function'
    ? nativeRuntime.sendMessage.bind(nativeRuntime)
    : null;
  const origRuntimeConnect = nativeRuntime && typeof nativeRuntime.connect === 'function'
    ? nativeRuntime.connect.bind(nativeRuntime)
    : null;

  function patchProp(obj, key, value) {
    if (!obj) return false;
    try {
      const desc = Object.getOwnPropertyDescriptor(obj, key);
      if (!desc || desc.writable) {
        obj[key] = value;
        if (obj[key] === value) return true;
      }
    } catch (_) {}
    try {
      Object.defineProperty(obj, key, {
        value,
        writable: true,
        configurable: true,
        enumerable: true,
      });
      return true;
    } catch (_) {}
    return false;
  }

  function callWithPromiseOrCallback(executor, callback) {
    if (typeof callback === 'function') {
      executor().then(
        (res) => {
          try { callback(res); } catch (_) {}
        },
        () => {
          try { callback(undefined); } catch (_) {}
        }
      );
      return undefined;
    }
    return executor();
  }

  function callNativeAsync(fn, args) {
    return new Promise((resolve) => {
      if (!fn) {
        resolve(undefined);
        return;
      }
      let settled = false;
      const done = (val) => {
        if (!settled) {
          settled = true;
          resolve(val);
        }
      };
      try {
        const ret = fn(...args, (res) => done(res));
        if (ret && typeof ret.then === 'function') {
          ret.then(done, () => done(undefined));
        }
      } catch (_) {
        done(undefined);
      }
    });
  }

  function loadSessionStateBestEffort() {
    if (storageLoaded) return Promise.resolve();
    storageLoaded = true;
    if (!nativeStorage || !nativeStorage.session || typeof nativeStorage.session.get !== 'function') {
      return Promise.resolve();
    }
    return callNativeAsync(nativeStorage.session.get.bind(nativeStorage.session), ['__edgeyActiveTabState'])
      .then((res) => {
        const saved = res && res.__edgeyActiveTabState;
        if (saved && typeof saved === 'object' && !cachedState.ctx) {
          if (saved.ctx) cachedState.ctx = saved.ctx;
          if (typeof saved.activeTabId === 'number') cachedState.activeTabId = saved.activeTabId;
          if (typeof saved.activeWindowId === 'number') cachedState.activeWindowId = saved.activeWindowId;
          if (typeof saved.popupTabId === 'number') cachedState.popupTabId = saved.popupTabId;
          if (typeof saved.popupWindowId === 'number') cachedState.popupWindowId = saved.popupWindowId;
        }
      })
      .catch(() => {});
  }

  function persistSessionStateBestEffort() {
    if (!nativeStorage || !nativeStorage.session || typeof nativeStorage.session.set !== 'function') {
      return;
    }
    try {
      const payload = {
        ctx: cachedState.ctx,
        activeTabId: cachedState.activeTabId,
        activeWindowId: cachedState.activeWindowId,
        popupTabId: cachedState.popupTabId,
        popupWindowId: cachedState.popupWindowId,
      };
      const ret = nativeStorage.session.set({ __edgeyActiveTabState: payload });
      if (ret && typeof ret.catch === 'function') ret.catch(() => {});
    } catch (_) {}
  }

  function normalizeUrlNoHashSlash(u) {
    if (typeof u !== 'string' || !u) return '';
    const hashIdx = u.indexOf('#');
    let base = hashIdx >= 0 ? u.slice(0, hashIdx) : u;
    if (base.length > 8 && base.endsWith('/')) {
      base = base.slice(0, -1);
    }
    return base;
  }

  function urlOrigin(u) {
    if (typeof u !== 'string' || !u) return '';
    try {
      const parsed = new URL(u);
      if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
        return parsed.origin;
      }
      return '';
    } catch (_) {
      return '';
    }
  }

  function isTriggerUrl(u) {
    if (typeof u !== 'string' || !u) return false;
    const q = u.indexOf('?');
    const h = u.indexOf('#');
    let end = u.length;
    if (q >= 0 && q < end) end = q;
    if (h >= 0 && h < end) end = h;
    return u.slice(0, end).endsWith(TRIGGER_SUFFIX);
  }

  function queryAllowsExtensionUrls(queryInfo) {
    if (!queryInfo || !queryInfo.url) return false;
    const patterns = Array.isArray(queryInfo.url) ? queryInfo.url : [queryInfo.url];
    return patterns.some((p) => typeof p === 'string' && p.startsWith('chrome-extension://'));
  }

  function escapeRegex(s) {
    return s.replace(/[.+?^${}()|[\]\\]/g, '\\$&');
  }

  function matchChromePattern(pattern, url) {
    if (typeof pattern !== 'string' || typeof url !== 'string') return false;
    if (pattern === '<all_urls>') {
      return /^(https?|file|ftp|ws|wss):\/\//.test(url);
    }
    const m = /^(\*|https?|file|ftp|chrome-extension):\/\/([^/]*)(\/.*)$/.exec(pattern);
    if (!m) return url === pattern;
    const [, schemePat, hostPat, pathPat] = m;
    let parsed;
    try {
      parsed = new URL(url);
    } catch (_) {
      return false;
    }
    const scheme = parsed.protocol.slice(0, -1);
    if (schemePat === '*') {
      if (scheme !== 'http' && scheme !== 'https') return false;
    } else if (scheme !== schemePat) {
      return false;
    }
    const host = parsed.hostname.toLowerCase();
    const hp = hostPat.toLowerCase();
    if (hp === '*') {
      // match any host
    } else if (hp.startsWith('*.')) {
      const suffix = hp.slice(2);
      if (host !== suffix && !host.endsWith('.' + suffix)) return false;
    } else if (hostPat.length > 0) {
      if (host !== hp) return false;
    }
    const fullPath = parsed.pathname + parsed.search;
    const pathRe = new RegExp('^' + escapeRegex(pathPat).replace(/\\\*/g, '.*') + '$');
    return pathRe.test(fullPath);
  }

  function matchesUrlFilter(urlFilter, tabUrl) {
    if (!urlFilter) return true;
    const patterns = Array.isArray(urlFilter) ? urlFilter : [urlFilter];
    return patterns.some((p) => matchChromePattern(p, tabUrl || ''));
  }

  function matchesTitleFilter(titleFilter, tabTitle) {
    if (typeof titleFilter !== 'string') return true;
    const re = new RegExp('^' + escapeRegex(titleFilter).replace(/\\\*/g, '.*') + '$');
    return re.test(tabTitle || '');
  }

  function getTabUrl(t) {
    return (t && (t.url || t.pendingUrl)) || '';
  }

  async function resolveTabsAndActive(overrideCtx, opts) {
    await loadSessionStateBestEffort();
    const ctx = overrideCtx !== undefined
      ? overrideCtx
      : (isWindowCtx && g.__edgeyActiveTabContext ? g.__edgeyActiveTabContext : cachedState.ctx);
    const allowExt = !!(opts && opts.allowExt);

    const allTabsRaw = origTabsQuery ? await callNativeAsync(origTabsQuery, [{}]) : [];
    const allTabs = Array.isArray(allTabsRaw) ? allTabsRaw : [];

    let selfTabId = null;
    if (isWindowCtx && origTabsGetCurrent) {
      const selfTab = await callNativeAsync(origTabsGetCurrent, []);
      if (selfTab && typeof selfTab.id === 'number') {
        selfTabId = selfTab.id;
      }
    }

    const ctxUrl = ctx && typeof ctx.url === 'string' ? ctx.url : '';
    const ctxIsExt = ctxUrl.startsWith('chrome-extension://');
    const ctxIsBlank = ctxUrl === 'about:blank';

    const realTabs = allTabs.filter((t) => {
      if (!t || typeof t !== 'object') return false;
      if (selfTabId !== null && t.id === selfTabId) return false;
      if (!isWindowCtx && cachedState.popupTabId !== null && t.id === cachedState.popupTabId) {
        return false;
      }
      const u = getTabUrl(t);
      if (isTriggerUrl(u)) return false;
      if (u === 'about:blank' && !ctxIsBlank) return false;
      if (!allowExt && !ctxIsExt && u.startsWith('chrome-extension://')) return false;
      return true;
    });

    let matched = null;
    if (ctx && ctx.hasWebView === false) {
      matched = null;
    } else if (ctx && ctxUrl) {
      const ctxTitle = typeof ctx.title === 'string' ? ctx.title : '';
      const ctxTabs = Array.isArray(ctx.tabs) ? ctx.tabs : [];

      // Determine occurrence index among same-URL tabs in Edgey's tab list
      let targetOcc = 0;
      if (typeof ctx.index === 'number') {
        for (const st of ctxTabs) {
          if (st && st.url === ctxUrl) {
            if (st.index === ctx.index) break;
            targetOcc++;
          }
        }
      }

      // 1. Exact URL match
      const exactUrl = realTabs.filter((t) => getTabUrl(t) === ctxUrl);
      if (exactUrl.length === 1) {
        matched = exactUrl[0];
      } else if (exactUrl.length > 1) {
        const byTitle = ctxTitle ? exactUrl.filter((t) => (t.title || '') === ctxTitle) : [];
        if (byTitle.length === 1) {
          matched = byTitle[0];
        } else {
          matched = exactUrl[Math.min(targetOcc, exactUrl.length - 1)];
        }
      }

      // 2. Exact URL ignoring hash fragment & trailing slash
      if (!matched) {
        const normCtx = normalizeUrlNoHashSlash(ctxUrl);
        if (normCtx) {
          const normMatches = realTabs.filter((t) => normalizeUrlNoHashSlash(getTabUrl(t)) === normCtx);
          if (normMatches.length === 1) {
            matched = normMatches[0];
          } else if (normMatches.length > 1) {
            const byTitle = ctxTitle ? normMatches.filter((t) => (t.title || '') === ctxTitle) : [];
            matched = byTitle.length > 0 ? byTitle[0] : normMatches[Math.min(targetOcc, normMatches.length - 1)];
          }
        }
      }

      // 3. Non-empty exact title match
      if (!matched && ctxTitle) {
        const titleMatches = realTabs.filter((t) => (t.title || '') === ctxTitle);
        if (titleMatches.length > 0) {
          matched = titleMatches[titleMatches.length - 1];
        }
      }

      // 4. Same origin for http/https
      if (!matched) {
        const origin = urlOrigin(ctxUrl);
        if (origin) {
          const originMatches = realTabs.filter((t) => urlOrigin(getTabUrl(t)) === origin);
          if (originMatches.length > 0) {
            matched = originMatches[originMatches.length - 1];
          }
        }
      }

      // 5. Fallback to cached activeTabId if still alive
      if (!matched && cachedState.activeTabId !== null) {
        matched = realTabs.find((t) => t.id === cachedState.activeTabId) || null;
      }
    } else if (cachedState.activeTabId !== null) {
      matched = realTabs.find((t) => t.id === cachedState.activeTabId) || null;
    }

    // In SW without any context yet, pick last real web tab
    if (!matched && !isWindowCtx && !(ctx && ctx.hasWebView === false)) {
      const webTabs = realTabs.filter((t) => /^(https?|file):\/\//.test(getTabUrl(t)));
      if (webTabs.length > 0) {
        matched = webTabs[webTabs.length - 1];
      }
    }

    const activeId = matched ? matched.id : null;
    const annotated = realTabs.map((t) => {
      const isAct = activeId !== null && t.id === activeId;
      return Object.assign({}, t, { active: isAct, highlighted: isAct });
    });
    const activeTab = activeId !== null ? annotated.find((t) => t.id === activeId) || null : null;

    if (activeTab) {
      cachedState.activeTabId = activeTab.id;
      cachedState.activeWindowId = activeTab.windowId;
    }

    return { tabs: annotated, activeTab, selfTabId };
  }

  function filterTabs(tabs, queryInfo) {
    if (!queryInfo || typeof queryInfo !== 'object') return tabs;
    const wantWindowId = typeof queryInfo.windowId === 'number' && queryInfo.windowId !== WINDOW_ID_CURRENT
      ? queryInfo.windowId
      : null;

    return tabs.filter((t) => {
      if (typeof queryInfo.active === 'boolean' && !!t.active !== queryInfo.active) return false;
      if (typeof queryInfo.highlighted === 'boolean' && !!t.highlighted !== queryInfo.highlighted) return false;
      if (typeof queryInfo.pinned === 'boolean' && !!t.pinned !== queryInfo.pinned) return false;
      if (typeof queryInfo.audible === 'boolean' && !!t.audible !== queryInfo.audible) return false;
      if (typeof queryInfo.muted === 'boolean') {
        const isMuted = !!(t.mutedInfo && t.mutedInfo.muted);
        if (isMuted !== queryInfo.muted) return false;
      }
      if (typeof queryInfo.status === 'string' && t.status !== queryInfo.status) return false;
      if (typeof queryInfo.index === 'number' && t.index !== queryInfo.index) return false;
      if (wantWindowId !== null && t.windowId !== wantWindowId) return false;
      if (queryInfo.url && !matchesUrlFilter(queryInfo.url, getTabUrl(t))) return false;
      if (typeof queryInfo.title === 'string' && !matchesTitleFilter(queryInfo.title, t.title || '')) return false;
      return true;
    });
  }

  // --- Track action/browserAction/pageAction onClicked listeners ---
  const actionClickedListeners = new Set();

  function wrapOnClicked(actionObj) {
    if (!actionObj || !actionObj.onClicked) return;
    const ev = actionObj.onClicked;
    if (ev.__edgeyWrapped) return;
    const origAdd = typeof ev.addListener === 'function' ? ev.addListener.bind(ev) : null;
    const origRemove = typeof ev.removeListener === 'function' ? ev.removeListener.bind(ev) : null;
    const origHas = typeof ev.hasListener === 'function' ? ev.hasListener.bind(ev) : null;
    const origHasAny = typeof ev.hasListeners === 'function' ? ev.hasListeners.bind(ev) : null;

    patchProp(ev, 'addListener', function (cb) {
      if (typeof cb === 'function') actionClickedListeners.add(cb);
      if (origAdd) return origAdd(cb);
    });
    patchProp(ev, 'removeListener', function (cb) {
      actionClickedListeners.delete(cb);
      if (origRemove) return origRemove(cb);
    });
    patchProp(ev, 'hasListener', function (cb) {
      return actionClickedListeners.has(cb) || (origHas ? origHas(cb) : false);
    });
    patchProp(ev, 'hasListeners', function () {
      return actionClickedListeners.size > 0 || (origHasAny ? origHasAny() : false);
    });
    patchProp(ev, '__edgeyWrapped', true);
  }

  wrapOnClicked(rawChrome.action);
  wrapOnClicked(rawChrome.browserAction);
  wrapOnClicked(rawChrome.pageAction);

  // --- Patch chrome.runtime.onMessage to intercept internal sync messages ---
  function wrapRuntimeOnMessage(rt) {
    if (!rt || !rt.onMessage || rt.onMessage.__edgeyWrapped) return;
    const onMsg = rt.onMessage;
    const origAdd = typeof onMsg.addListener === 'function' ? onMsg.addListener.bind(onMsg) : null;
    const origRemove = typeof onMsg.removeListener === 'function' ? onMsg.removeListener.bind(onMsg) : null;
    const listenerMap = new WeakMap();

    if (origAdd) {
      origAdd((msg, sender, sendResponse) => {
        if (!msg || typeof msg !== 'object' || !msg.__edgeyInternal) return undefined;
        if (msg.__edgeyInternal === 'setActiveTab') {
          cachedState.ctx = msg.ctx || null;
          if (typeof msg.activeTabId === 'number') cachedState.activeTabId = msg.activeTabId;
          if (typeof msg.activeWindowId === 'number') cachedState.activeWindowId = msg.activeWindowId;
          if (typeof msg.popupTabId === 'number') cachedState.popupTabId = msg.popupTabId;
          if (typeof msg.popupWindowId === 'number') cachedState.popupWindowId = msg.popupWindowId;
          persistSessionStateBestEffort();
          try { sendResponse({ ok: true }); } catch (_) {}
          return false;
        }
        if (msg.__edgeyInternal === 'actionClicked') {
          if (msg.ctx) cachedState.ctx = msg.ctx;
          if (typeof msg.popupTabId === 'number') cachedState.popupTabId = msg.popupTabId;
          if (typeof msg.popupWindowId === 'number') cachedState.popupWindowId = msg.popupWindowId;
          resolveTabsAndActive(cachedState.ctx)
            .then(({ activeTab }) => {
              persistSessionStateBestEffort();
              if (actionClickedListeners.size === 0) {
                try { sendResponse({ handled: false }); } catch (_) {}
                return;
              }
              for (const fn of Array.from(actionClickedListeners)) {
                try {
                  fn(activeTab || undefined);
                } catch (_) {}
              }
              try { sendResponse({ handled: true }); } catch (_) {}
            })
            .catch(() => {
              try { sendResponse({ handled: false }); } catch (_) {}
            });
          return true;
        }
        return false;
      });
    }

    patchProp(onMsg, 'addListener', function (cb) {
      if (typeof cb !== 'function' || !origAdd) return;
      if (listenerMap.has(cb)) return;
      const wrapped = function (msg, sender, sendResponse) {
        if (msg && typeof msg === 'object' && msg.__edgeyInternal) return undefined;
        return cb(msg, sender, sendResponse);
      };
      listenerMap.set(cb, wrapped);
      return origAdd(wrapped);
    });

    patchProp(onMsg, 'removeListener', function (cb) {
      if (!origRemove) return;
      const wrapped = listenerMap.get(cb);
      if (wrapped) {
        listenerMap.delete(cb);
        return origRemove(wrapped);
      }
      return origRemove(cb);
    });

    patchProp(onMsg, '__edgeyWrapped', true);
  }

  wrapRuntimeOnMessage(nativeRuntime);

  // --- Popup-to-SW active tab context push ---
  function pushActiveTabContext() {
    if (!isWindowCtx || !origRuntimeSendMessage) return Promise.resolve();
    const ctx = g.__edgeyActiveTabContext || cachedState.ctx;
    if (!ctx) return Promise.resolve();
    cachedState.ctx = ctx;

    const p = resolveTabsAndActive(ctx)
      .then(({ activeTab, selfTabId }) => {
        let popupWindowId = null;
        if (origTabsGetCurrent) {
          return callNativeAsync(origTabsGetCurrent, []).then((selfTab) => {
            if (selfTab && typeof selfTab.windowId === 'number') {
              popupWindowId = selfTab.windowId;
            }
            return { activeTab, selfTabId, popupWindowId };
          });
        }
        return { activeTab, selfTabId, popupWindowId };
      })
      .then(({ activeTab, selfTabId, popupWindowId }) => {
        const msg = {
          __edgeyInternal: 'setActiveTab',
          ctx,
          activeTabId: activeTab ? activeTab.id : null,
          activeWindowId: activeTab ? activeTab.windowId : null,
          popupTabId: selfTabId,
          popupWindowId,
        };
        return new Promise((resolve) => {
          let done = false;
          const finish = () => {
            if (!done) {
              done = true;
              resolve();
            }
          };
          const timer = setTimeout(finish, 80);
          try {
            const ret = origRuntimeSendMessage(msg, () => {
              clearTimeout(timer);
              void nativeRuntime.lastError;
              finish();
            });
            if (ret && typeof ret.then === 'function') {
              ret.then(
                () => { clearTimeout(timer); finish(); },
                () => { clearTimeout(timer); finish(); }
              );
            }
          } catch (_) {
            clearTimeout(timer);
            finish();
          }
        });
      })
      .catch(() => {});

    initSyncPromise = p;
    return p;
  }

  g.__edgeyPushActiveTabContext = pushActiveTabContext;

  if (isWindowCtx && g.__edgeyActiveTabContext) {
    pushActiveTabContext();
  }

  // Wait up to 80ms for initial active-tab sync before popup sends messages to SW
  function awaitInitSync() {
    if (!isWindowCtx || !initSyncPromise) return Promise.resolve();
    return new Promise((resolve) => {
      let done = false;
      const finish = () => {
        if (!done) {
          done = true;
          resolve();
        }
      };
      const timer = setTimeout(finish, 80);
      initSyncPromise.then(
        () => { clearTimeout(timer); finish(); },
        () => { clearTimeout(timer); finish(); }
      );
    });
  }

  if (isWindowCtx && origRuntimeSendMessage) {
    patchProp(nativeRuntime, 'sendMessage', function (...args) {
      const first = args[0];
      const isInternal = first && typeof first === 'object' && !!first.__edgeyInternal;
      if (isInternal || !initSyncPromise) {
        return origRuntimeSendMessage(...args);
      }
      const lastArg = args[args.length - 1];
      if (typeof lastArg === 'function') {
        awaitInitSync().then(() => {
          try { origRuntimeSendMessage(...args); } catch (_) {}
        });
        return undefined;
      }
      return awaitInitSync().then(() => origRuntimeSendMessage(...args));
    });
  }

  if (isWindowCtx && origRuntimeConnect) {
    patchProp(nativeRuntime, 'connect', function (...args) {
      if (initSyncPromise) {
        // Fire-and-forget best effort since runtime.connect must return a Port synchronously
        void initSyncPromise;
      }
      return origRuntimeConnect(...args);
    });
  }

  // --- Patch chrome.tabs APIs ---
  if (nativeTabs) {
    if (origTabsQuery) {
      patchProp(nativeTabs, 'query', function (queryInfo, callback) {
        const qi = queryInfo && typeof queryInfo === 'object' ? queryInfo : {};
        return callWithPromiseOrCallback(async () => {
          const allowExt = queryAllowsExtensionUrls(qi);
          const { tabs, activeTab } = await resolveTabsAndActive(undefined, { allowExt });
          if (qi.active === true) {
            if (!activeTab) return [];
            return filterTabs([activeTab], qi);
          }
          return filterTabs(tabs, qi);
        }, callback);
      });
    }

    if (origTabsCaptureVisibleTab) {
      patchProp(nativeTabs, 'captureVisibleTab', function (...args) {
        let windowId;
        let options;
        let callback;
        if (typeof args[0] === 'number' || args[0] === null) {
          windowId = args[0];
          if (typeof args[1] === 'function') {
            callback = args[1];
          } else {
            options = args[1];
            callback = typeof args[2] === 'function' ? args[2] : undefined;
          }
        } else if (typeof args[0] === 'object' && args[0] !== null) {
          options = args[0];
          callback = typeof args[1] === 'function' ? args[1] : undefined;
        } else if (typeof args[0] === 'function') {
          callback = args[0];
        }
        if (windowId === undefined || windowId === null || windowId === WINDOW_ID_CURRENT) {
          return callWithPromiseOrCallback(async () => {
            const { activeTab } = await resolveTabsAndActive();
            const wid = activeTab ? activeTab.windowId : undefined;
            const callArgs = options !== undefined
              ? (wid !== undefined ? [wid, options] : [options])
              : (wid !== undefined ? [wid] : []);
            return callNativeAsync(origTabsCaptureVisibleTab, callArgs);
          }, callback);
        }
        return origTabsCaptureVisibleTab(...args);
      });
    }

    function wrapOptionalTabIdMethod(name, origFn) {
      if (!origFn) return;
      patchProp(nativeTabs, name, function (...args) {
        const first = args[0];
        const needsActiveTabId = first === undefined || first === null || typeof first === 'object' || typeof first === 'function';
        if (!needsActiveTabId) {
          return origFn(...args);
        }
        let callback;
        const restArgs = [...args];
        if (restArgs.length > 0 && typeof restArgs[restArgs.length - 1] === 'function') {
          callback = restArgs.pop();
        }
        if (restArgs.length > 0 && (restArgs[0] === undefined || restArgs[0] === null)) {
          restArgs.shift();
        }
        return callWithPromiseOrCallback(async () => {
          const { activeTab } = await resolveTabsAndActive();
          if (!activeTab) return undefined;
          return callNativeAsync(origFn, [activeTab.id, ...restArgs]);
        }, callback);
      });
    }

    wrapOptionalTabIdMethod('reload', origTabsReload);
    wrapOptionalTabIdMethod('update', origTabsUpdate);
    wrapOptionalTabIdMethod('goBack', origTabsGoBack);
    wrapOptionalTabIdMethod('goForward', origTabsGoForward);
    wrapOptionalTabIdMethod('getZoom', origTabsGetZoom);
    wrapOptionalTabIdMethod('setZoom', origTabsSetZoom);
    wrapOptionalTabIdMethod('executeScript', origTabsExecuteScript);
    wrapOptionalTabIdMethod('insertCSS', origTabsInsertCSS);

    if (origTabsCreate && isWindowCtx) {
      patchProp(nativeTabs, 'create', function (createProperties, callback) {
        const props = createProperties && typeof createProperties === 'object' ? createProperties : {};
        if (!hasWebViewBridge()) {
          return origTabsCreate(props, callback);
        }
        let targetUrl = typeof props.url === 'string' ? props.url : '';
        if (targetUrl && !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(targetUrl)) {
          if (nativeRuntime && typeof nativeRuntime.getURL === 'function') {
            try {
              targetUrl = nativeRuntime.getURL(targetUrl.replace(/^\/+/, ''));
            } catch (_) {}
          }
        }
        const active = props.active !== false;
        return callWithPromiseOrCallback(async () => {
          try {
            window.chrome.webview.postMessage(JSON.stringify({
              type: 'ext_open_tab',
              url: targetUrl,
              active,
            }));
          } catch (_) {}
          return {
            id: -1,
            windowId: -1,
            index: 0,
            active,
            highlighted: active,
            pinned: !!props.pinned,
            incognito: false,
            url: targetUrl,
          };
        }, callback);
      });
    }
  }

  // --- Patch chrome.windows APIs ---
  if (nativeWindows) {
    function wrapGetWindow(name, origFn) {
      if (!origFn) return;
      patchProp(nativeWindows, name, function (getInfoOrCb, maybeCb) {
        let getInfo = null;
        let callback;
        if (typeof getInfoOrCb === 'function') {
          callback = getInfoOrCb;
        } else {
          getInfo = getInfoOrCb && typeof getInfoOrCb === 'object' ? getInfoOrCb : null;
          callback = typeof maybeCb === 'function' ? maybeCb : undefined;
        }
        return callWithPromiseOrCallback(async () => {
          const { tabs, activeTab } = await resolveTabsAndActive();
          const win = {
            id: activeTab ? activeTab.windowId : -1,
            focused: true,
            alwaysOnTop: false,
            incognito: false,
            type: 'normal',
            state: 'normal',
          };
          if (getInfo && getInfo.populate) {
            win.tabs = tabs;
          }
          return win;
        }, callback);
      });
    }

    wrapGetWindow('getCurrent', origWindowsGetCurrent);
    wrapGetWindow('getLastFocused', origWindowsGetLastFocused);
  }

  // Mirror patched references onto globalThis.browser when present
  if (g.browser && g.browser !== rawChrome) {
    if (g.browser.tabs && nativeTabs) {
      for (const k of ['query', 'captureVisibleTab', 'reload', 'update', 'goBack', 'goForward', 'getZoom', 'setZoom', 'executeScript', 'insertCSS', 'create']) {
        if (nativeTabs[k]) patchProp(g.browser.tabs, k, nativeTabs[k]);
      }
    }
    if (g.browser.windows && nativeWindows) {
      for (const k of ['getCurrent', 'getLastFocused']) {
        if (nativeWindows[k]) patchProp(g.browser.windows, k, nativeWindows[k]);
      }
    }
  }
})();
