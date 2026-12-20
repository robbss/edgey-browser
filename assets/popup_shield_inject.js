(() => {
  if (window.__edgeyPopupShieldInstalled) return;
  if (location.protocol !== "http:" && location.protocol !== "https:") return;
  window.__edgeyPopupShieldInstalled = true;
  if (typeof window.__edgeyShieldPaused !== "boolean") {
    window.__edgeyShieldPaused = false;
  }

  const MULTI_PART_TLDS = new Set([
    "co.uk", "org.uk", "gov.uk", "ac.uk",
    "com.au", "net.au", "org.au",
    "co.jp", "co.nz", "co.in", "com.br", "com.mx",
    "co.za", "com.tr", "com.cn", "com.tw", "com.sg",
  ]);

  const OAUTH_ALLOWLIST = new Set([
    "accounts.google.com",
    "login.microsoftonline.com",
    "login.live.com",
    "github.com",
    "appleid.apple.com",
    "discord.com",
    "auth0.com",
    "okta.com",
    "stripe.com",
    "paypal.com",
    "checkout.stripe.com",
    "id.twitch.tv",
    "store.steampowered.com",
  ]);

  let lastRealLink = null;
  let lastTrustedClickAt = 0;

  function postBlocked(url) {
    try {
      window.chrome?.webview?.postMessage(
        JSON.stringify({ type: "popup_blocked", url: url || "about:blank" })
      );
    } catch (_) {}
  }

  function hostOf(rawUrl) {
    try {
      const u = new URL(rawUrl, location.href);
      return (u.hostname || "").toLowerCase();
    } catch (_) {
      return "";
    }
  }

  function resolveUrl(rawUrl) {
    if (!rawUrl || String(rawUrl).trim() === "") return "about:blank";
    try {
      return new URL(rawUrl, location.href).href;
    } catch (_) {
      return String(rawUrl);
    }
  }

  function registrableDomain(host) {
    const h = String(host || "").toLowerCase().replace(/\.$/, "");
    if (!h) return "";
    if (/^\d{1,3}(\.\d{1,3}){3}$/.test(h) || h.includes(":")) return h;
    const parts = h.split(".").filter(Boolean);
    if (parts.length <= 2) return h;
    const tail2 = parts.slice(-2).join(".");
    if (MULTI_PART_TLDS.has(tail2) && parts.length >= 3) {
      return parts.slice(-3).join(".");
    }
    return tail2;
  }

  function isSameSite(targetHost) {
    if (!targetHost) return true;
    return registrableDomain(targetHost) === registrableDomain(location.hostname);
  }

  function isAllowlistedHost(host) {
    const h = String(host || "").toLowerCase();
    if (!h) return false;
    if (OAUTH_ALLOWLIST.has(h)) return true;
    for (const allowed of OAUTH_ALLOWLIST) {
      if (h.endsWith("." + allowed)) return true;
    }
    return false;
  }

  function makeDummyWindow() {
    const noop = () => {};
    const dummyLoc = { href: "about:blank", assign: noop, replace: noop, reload: noop };
    return {
      closed: false,
      opener: null,
      location: dummyLoc,
      focus: noop,
      blur: noop,
      close: noop,
      postMessage: noop,
      moveTo: noop,
      resizeTo: noop,
      document: { open: noop, write: noop, writeln: noop, close: noop },
    };
  }

  function isHijackOverlay(el) {
    if (!el || el.nodeType !== 1) return false;
    const tag = el.tagName;
    if (tag !== "A" && tag !== "DIV" && tag !== "INS" && tag !== "IFRAME") return false;
    if (el === document.body || el === document.documentElement) return false;
    let rect;
    try {
      rect = el.getBoundingClientRect();
    } catch (_) {
      return false;
    }
    if (rect.width < window.innerWidth * 0.45 || rect.height < window.innerHeight * 0.45) {
      return false;
    }
    let cs;
    try {
      cs = window.getComputedStyle(el);
    } catch (_) {
      return false;
    }
    if (cs.position !== "fixed" && cs.position !== "absolute") return false;
    const opacity = parseFloat(cs.opacity);
    const zIndex = parseInt(cs.zIndex, 10) || 0;
    const bg = cs.backgroundColor || "";
    const transparentBg =
      bg === "transparent" || /^rgba\(\s*\d+\s*,\s*\d+\s*,\s*\d+\s*,\s*0(\.0+)?\s*\)$/.test(bg);
    const text = (el.textContent || "").trim();

    if (!Number.isNaN(opacity) && opacity <= 0.05) return true;
    if (zIndex >= 999 && transparentBg && text.length === 0) {
      if (tag === "A") {
        const h = hostOf(el.getAttribute("href") || "");
        if (h && !isSameSite(h)) return true;
      } else if (el.children.length === 0) {
        return true;
      }
    }
    return false;
  }

  function neutralizeElement(el) {
    try {
      el.style.setProperty("pointer-events", "none", "important");
      el.style.setProperty("display", "none", "important");
    } catch (_) {}
  }

  function onUserPointerOrClick(e) {
    if (window.__edgeyShieldPaused) return;
    if (!e || !e.isTrusted) return;
    lastTrustedClickAt = Date.now();
    const target = e.target;
    if (!target || target.nodeType !== 1) return;

    // Check target and immediate ancestors for transparent click-catcher overlays
    let cur = target;
    for (let i = 0; i < 4 && cur && cur.nodeType === 1; i++) {
      if (isHijackOverlay(cur)) {
        const blockedUrl =
          cur.tagName === "A" ? resolveUrl(cur.getAttribute("href") || "") : "about:blank";
        e.preventDefault();
        e.stopImmediatePropagation();
        neutralizeElement(cur);
        postBlocked(blockedUrl);
        return;
      }
      cur = cur.parentElement;
    }

    const link = typeof target.closest === "function" ? target.closest("a[href]") : null;
    if (link) {
      const rawHref = (link.getAttribute("href") || "").trim();
      if (rawHref && rawHref !== "#" && !/^javascript:/i.test(rawHref)) {
        const resolved = resolveUrl(rawHref);
        lastRealLink = { href: resolved, host: hostOf(resolved), time: Date.now() };
      }
    }
  }

  document.addEventListener("pointerdown", onUserPointerOrClick, true);
  document.addEventListener("click", onUserPointerOrClick, true);

  // Wrap window.open
  const origOpen = window.open;
  try {
    Object.defineProperty(window, "open", {
      configurable: true,
      writable: true,
      value: function edgeySafeOpen(url, target, features) {
        if (window.__edgeyShieldPaused) {
          return origOpen.call(this, url, target, features);
        }
        const resolved = resolveUrl(url);
        const h = resolved === "about:blank" ? "" : hostOf(resolved);

        if (resolved !== "about:blank") {
          if (isSameSite(h) || isAllowlistedHost(h)) {
            return origOpen.call(this, url, target, features);
          }
          if (
            lastRealLink &&
            Date.now() - lastRealLink.time <= 1500 &&
            lastRealLink.host &&
            registrableDomain(lastRealLink.host) === registrableDomain(h)
          ) {
            return origOpen.call(this, url, target, features);
          }
        } else if (Date.now() - lastTrustedClickAt > 2000) {
          postBlocked("about:blank");
          return makeDummyWindow();
        }

        // Cross-origin popup or empty popunder window
        postBlocked(resolved);
        return makeDummyWindow();
      },
    });
  } catch (_) {}

  // Wrap synthetic cross-site HTMLAnchorElement.prototype.click()
  const origAnchorClick = HTMLAnchorElement.prototype.click;
  try {
    HTMLAnchorElement.prototype.click = function edgeySafeAnchorClick() {
      if (window.__edgeyShieldPaused) {
        return origAnchorClick.call(this);
      }
      if (this.hasAttribute("download")) {
        return origAnchorClick.call(this);
      }
      const rawHref = (this.getAttribute("href") || "").trim();
      if (!rawHref || /^(blob:|data:|magnet:|mailto:)/i.test(rawHref)) {
        return origAnchorClick.call(this);
      }
      const resolved = resolveUrl(rawHref);
      const h = hostOf(resolved);
      if (isSameSite(h) || isAllowlistedHost(h)) {
        return origAnchorClick.call(this);
      }
      if (this.target === "_blank" || !this.isConnected) {
        postBlocked(resolved);
        return undefined;
      }
      return origAnchorClick.call(this);
    };
  } catch (_) {}

  // Throttled invisible fullscreen click-catcher sweeper
  let sweepCount = 0;
  let sweepTimer = null;
  function sweepOverlays() {
    if (window.__edgeyShieldPaused || sweepCount >= 20) return;
    sweepCount++;
    const candidates = document.querySelectorAll(
      'body > a[style*="fixed"], body > div[style*="fixed"], body > ins[style*="fixed"], body > iframe[style*="fixed"]'
    );
    for (const el of candidates) {
      if (isHijackOverlay(el)) {
        let cs;
        try {
          cs = window.getComputedStyle(el);
        } catch (_) {
          continue;
        }
        const z = parseInt(cs.zIndex, 10) || 0;
        const r = el.getBoundingClientRect();
        if (r.width >= window.innerWidth * 0.75 && r.height >= window.innerHeight * 0.75 && z >= 9999) {
          neutralizeElement(el);
        }
      }
    }
  }

  function scheduleSweep() {
    if (sweepCount >= 20 || sweepTimer) return;
    sweepTimer = setTimeout(() => {
      sweepTimer = null;
      sweepOverlays();
    }, 250);
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", scheduleSweep, { once: true });
  } else {
    scheduleSweep();
  }
  try {
    const mo = new MutationObserver(scheduleSweep);
    const startObs = () => {
      if (document.documentElement) {
        mo.observe(document.documentElement, { childList: true, subtree: true });
      }
    };
    startObs();
  } catch (_) {}
})();
