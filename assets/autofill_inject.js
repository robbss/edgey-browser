(() => {
  if (window.__edgeyAutofillInstalled) return;
  window.__edgeyAutofillInstalled = true;

  let lastSent = "";
  let lastSentAt = 0;
  let activeLoginEl = null;
  let blurTimer = null;

  const LOGIN_NAME_RE = /\b(user(name)?|login|email|identifier|account|acct|signin|sign_in)\b/i;

  function postMessage(payload) {
    try {
      if (window.chrome && window.chrome.webview) {
        window.chrome.webview.postMessage(JSON.stringify(payload));
      }
    } catch (_) {}
  }

  function isVisibleEditable(el) {
    if (!el || el.tagName !== "INPUT" || el.disabled || el.readOnly) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }

  function hasVisiblePassword(root) {
    return Array.from((root || document).querySelectorAll('input[type="password"]')).some(
      isVisibleEditable
    );
  }

  function isLoginField(el) {
    if (window !== window.top || !isVisibleEditable(el)) return false;
    const rawType = (el.getAttribute("type") || "").toLowerCase();
    if (rawType === "password") return true;
    if (rawType === "search") return false;
    if (!["", "text", "email", "tel"].includes(rawType)) return false;
    if (hasVisiblePassword(el.form || document)) return true;

    const ac = (el.getAttribute("autocomplete") || "").toLowerCase();
    if (ac.includes("username") || ac.includes("email")) return true;
    if (rawType === "email") return true;
    const ident = `${el.name || ""} ${el.id || ""}`;
    return LOGIN_NAME_RE.test(ident);
  }

  function notifyFieldFocus(el) {
    if (!isLoginField(el)) return;
    if (blurTimer) {
      clearTimeout(blurTimer);
      blurTimer = null;
    }
    const r = el.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) return;
    activeLoginEl = el;
    postMessage({
      type: "vault_field_focus",
      left: r.left,
      top: r.top,
      width: r.width,
      bottom: r.bottom,
      isPassword: (el.getAttribute("type") || "").toLowerCase() === "password",
    });
  }

  function scheduleFieldBlur(immediate) {
    if (blurTimer) {
      clearTimeout(blurTimer);
      blurTimer = null;
    }
    if (immediate) {
      activeLoginEl = null;
      postMessage({ type: "vault_field_blur" });
      return;
    }
    blurTimer = setTimeout(() => {
      blurTimer = null;
      activeLoginEl = null;
      postMessage({ type: "vault_field_blur" });
    }, 150);
  }

  function findUsernameInput(pwInput, root) {
    const scope = root || document;
    const candidates = Array.from(
      scope.querySelectorAll(
        'input[type="email"], input[autocomplete="username"], input[type="text"], input:not([type])'
      )
    ).filter((el) => {
      if (el.disabled || el.readOnly) return false;
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    });

    // Prefer autocomplete="username" or type="email"
    const preferred = candidates.find(
      (el) => el.getAttribute("autocomplete") === "username" || el.type === "email"
    );
    if (preferred) return preferred;

    // Otherwise closest visible text input before password input
    const idx = candidates.filter(
      (el) =>
        el.compareDocumentPosition(pwInput) & Node.DOCUMENT_POSITION_FOLLOWING
    );
    return idx.length ? idx[idx.length - 1] : candidates[0] || null;
  }

  function captureFromScope(scope) {
    const pwInputs = Array.from(
      (scope || document).querySelectorAll('input[type="password"]')
    ).filter((el) => el.value && el.value.length > 0);
    if (!pwInputs.length) return;

    const pw = pwInputs[0];
    const userEl = findUsernameInput(pw, scope);
    const username = userEl ? String(userEl.value || "").trim() : "";
    const password = String(pw.value || "");
    if (!password) return;

    const sig = `${username}\0${password}`;
    const now = Date.now();
    if (sig === lastSent && now - lastSentAt < 2000) return;
    lastSent = sig;
    lastSentAt = now;

    try {
      if (window.chrome && window.chrome.webview) {
        window.chrome.webview.postMessage(
          JSON.stringify({
            type: "vault_capture",
            username,
            password,
          })
        );
      }
    } catch (_) {}
  }

  window.addEventListener(
    "submit",
    (e) => {
      if (e.target && e.target.querySelector) {
        captureFromScope(e.target);
      }
    },
    true
  );

  window.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Enter" && e.target && e.target.type === "password") {
        captureFromScope(e.target.form || document);
      }
    },
    true
  );

  window.addEventListener(
    "click",
    (e) => {
      const btn = e.target && e.target.closest && e.target.closest('button, input[type="submit"]');
      if (btn) {
        captureFromScope(btn.form || document);
      }
    },
    true
  );

  window.addEventListener(
    "focusin",
    (e) => {
      if (e.target && e.target.tagName === "INPUT") {
        notifyFieldFocus(e.target);
      }
    },
    true
  );

  window.addEventListener(
    "mousedown",
    (e) => {
      if (e.button === 0 && e.target && e.target.tagName === "INPUT" && isLoginField(e.target)) {
        notifyFieldFocus(e.target);
      }
    },
    true
  );

  window.addEventListener(
    "focusout",
    (e) => {
      if (activeLoginEl && e.target === activeLoginEl) {
        scheduleFieldBlur(false);
      }
    },
    true
  );

  window.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape" && activeLoginEl) {
        scheduleFieldBlur(true);
      }
    },
    true
  );

  window.addEventListener(
    "scroll",
    () => {
      if (activeLoginEl) {
        scheduleFieldBlur(true);
      }
    },
    true
  );

  function checkInitialFocus() {
    if (document.activeElement && isLoginField(document.activeElement)) {
      notifyFieldFocus(document.activeElement);
    }
  }
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", checkInitialFocus, { once: true });
  } else {
    checkInitialFocus();
  }
  window.addEventListener("load", checkInitialFocus, { once: true });
  setTimeout(checkInitialFocus, 150);
})();
