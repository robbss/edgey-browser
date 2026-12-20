(() => {
  if (window.__edgeyRecorderInstalled) return;
  window.__edgeyRecorderInstalled = true;

  const HUD_ID = "__edgey-recorder-hud";
  let active = false;
  let stepCount = 0;
  let shadowRoot = null;
  let hostEl = null;
  let countEl = null;
  let listeners = [];

  function post(payload) {
    try {
      window.chrome?.webview?.postMessage(JSON.stringify(payload));
    } catch (_) {}
  }

  function isInsideHud(target) {
    if (!target) return false;
    if (target.id === HUD_ID) return true;
    try {
      return typeof target.closest === "function" && !!target.closest("#" + HUD_ID);
    } catch (_) {
      return false;
    }
  }

  function isUnique(selector) {
    try {
      return document.querySelectorAll(selector).length === 1;
    } catch (_) {
      return false;
    }
  }

  function cssEscape(val) {
    if (window.CSS && typeof window.CSS.escape === "function") {
      return window.CSS.escape(val);
    }
    return String(val).replace(/([^\w-])/g, "\\$1");
  }

  function looksDynamicId(id) {
    if (!id || id.length > 40) return true;
    if (/^[0-9a-f]{8}-[0-9a-f]{4}/i.test(id)) return true;
    if (/\d{5,}/.test(id)) return true;
    return false;
  }

  function computeSelector(el) {
    if (!el || el.nodeType !== 1) return "";
    const tag = el.tagName.toLowerCase();

    const testId = el.getAttribute("data-testid") || el.getAttribute("data-test");
    if (testId) {
      const attr = el.hasAttribute("data-testid") ? "data-testid" : "data-test";
      const s = `[${attr}="${testId.replace(/"/g, '\\"')}"]`;
      if (isUnique(s)) return s;
    }

    if (el.id && !looksDynamicId(el.id)) {
      const s = `#${cssEscape(el.id)}`;
      if (isUnique(s)) return s;
    }

    const nameAttr = el.getAttribute("name");
    if (nameAttr) {
      const s = `${tag}[name="${nameAttr.replace(/"/g, '\\"')}"]`;
      if (isUnique(s)) return s;
    }

    const aria = el.getAttribute("aria-label");
    if (aria && aria.length <= 60) {
      const s = `${tag}[aria-label="${aria.replace(/"/g, '\\"')}"]`;
      if (isUnique(s)) return s;
    }

    const parts = [];
    let cur = el;
    for (let depth = 0; depth < 4 && cur && cur.nodeType === 1 && cur.tagName !== "HTML"; depth++) {
      let part = cur.tagName.toLowerCase();
      if (cur.id && !looksDynamicId(cur.id)) {
        part = `#${cssEscape(cur.id)}`;
        parts.unshift(part);
        const joined = parts.join(" > ");
        if (isUnique(joined)) return joined;
        break;
      }
      const parent = cur.parentElement;
      if (parent) {
        const siblings = Array.from(parent.children).filter(
          (c) => c.tagName === cur.tagName
        );
        if (siblings.length > 1) {
          part += `:nth-of-type(${siblings.indexOf(cur) + 1})`;
        }
      }
      parts.unshift(part);
      const joined = parts.join(" > ");
      if (isUnique(joined)) return joined;
      cur = parent;
    }
    return parts.join(" > ");
  }

  function describeElement(el) {
    if (!el) return "";
    const aria = el.getAttribute("aria-label");
    if (aria) return aria.trim().slice(0, 48);
    const placeholder = el.getAttribute("placeholder");
    if (placeholder) return placeholder.trim().slice(0, 48);
    const txt = (el.innerText || el.textContent || "").replace(/\s+/g, " ").trim();
    if (txt) return txt.slice(0, 48);
    return el.tagName.toLowerCase();
  }

  function isSensitiveInput(el) {
    if (!el || !el.tagName) return false;
    const tag = el.tagName.toLowerCase();
    if (tag !== "input" && tag !== "textarea") return false;
    const type = (el.getAttribute("type") || "").toLowerCase();
    if (type === "password") return true;
    const ac = (el.getAttribute("autocomplete") || "").toLowerCase();
    return /password|cc-number|cc-csc|one-time-code/.test(ac);
  }

  function ensureHud() {
    if (hostEl && hostEl.isConnected) return;
    hostEl = document.createElement("div");
    hostEl.id = HUD_ID;
    hostEl.style.cssText = "all:initial;position:fixed;right:16px;bottom:16px;z-index:2147483647;pointer-events:auto;";
    shadowRoot = hostEl.attachShadow({ mode: "open" });

    const style = document.createElement("style");
    style.textContent = `
      .pill {
        display: flex;
        align-items: center;
        gap: 9px;
        padding: 8px 12px;
        border-radius: 999px;
        background: rgba(16, 18, 23, 0.95);
        border: 1px solid rgba(239, 68, 68, 0.48);
        box-shadow: 0 10px 28px rgba(0, 0, 0, 0.55);
        color: #f1f5f9;
        font-family: "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif;
        font-size: 12px;
        backdrop-filter: blur(10px);
      }
      .dot {
        width: 8px;
        height: 8px;
        border-radius: 50%;
        background: #ef4444;
        box-shadow: 0 0 8px rgba(239, 68, 68, 0.8);
        animation: pulse 1.2s ease-in-out infinite;
      }
      @keyframes pulse {
        0%, 100% { opacity: 1; transform: scale(1); }
        50% { opacity: 0.45; transform: scale(0.85); }
      }
      .label {
        font-weight: 600;
        color: #e2e8f0;
        white-space: nowrap;
      }
      button {
        border: 1px solid rgba(255, 255, 255, 0.14);
        border-radius: 999px;
        padding: 4px 10px;
        font-size: 11.5px;
        font-weight: 600;
        cursor: pointer;
        font-family: inherit;
        transition: background 120ms ease, color 120ms ease;
      }
      .stop {
        background: #ef4444;
        border-color: #ef4444;
        color: #ffffff;
      }
      .stop:hover { background: #dc2626; }
      .cancel {
        background: transparent;
        color: #94a3b8;
      }
      .cancel:hover {
        background: rgba(255, 255, 255, 0.08);
        color: #e2e8f0;
      }
    `;

    const pill = document.createElement("div");
    pill.className = "pill";

    const dot = document.createElement("span");
    dot.className = "dot";

    countEl = document.createElement("span");
    countEl.className = "label";
    updateCountText();

    const stopBtn = document.createElement("button");
    stopBtn.className = "stop";
    stopBtn.textContent = "Stop & Save";
    stopBtn.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      post({ type: "recorder_stop" });
    });

    const cancelBtn = document.createElement("button");
    cancelBtn.className = "cancel";
    cancelBtn.textContent = "Cancel";
    cancelBtn.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      post({ type: "recorder_cancel" });
    });

    pill.appendChild(dot);
    pill.appendChild(countEl);
    pill.appendChild(stopBtn);
    pill.appendChild(cancelBtn);
    shadowRoot.appendChild(style);
    shadowRoot.appendChild(pill);
    (document.body || document.documentElement).appendChild(hostEl);
  }

  function updateCountText() {
    if (!countEl) return;
    countEl.textContent = `Recording · ${stepCount} ${stepCount === 1 ? "step" : "steps"}`;
  }

  function bind(type, fn) {
    document.addEventListener(type, fn, true);
    listeners.push([type, fn]);
  }

  function unbindAll() {
    for (const [type, fn] of listeners) {
      document.removeEventListener(type, fn, true);
    }
    listeners = [];
  }

  function onClick(e) {
    if (!active || isInsideHud(e.target)) return;
    if (e.button !== 0) return;
    const raw = e.target;
    if (!raw || raw.nodeType !== 1) return;
    const el =
      raw.closest('a, button, [role="button"], input, select, textarea, label, [onclick]') ||
      raw;
    if (isSensitiveInput(el)) return;
    const selector = computeSelector(el);
    if (!selector) return;
    post({
      type: "recorder_step",
      step: {
        action: "click",
        selector,
        label: describeElement(el),
      },
    });
  }

  function onChange(e) {
    if (!active || isInsideHud(e.target)) return;
    const el = e.target;
    if (!el || !el.tagName) return;
    const tag = el.tagName.toLowerCase();
    if (tag === "select") {
      const selector = computeSelector(el);
      if (!selector) return;
      post({
        type: "recorder_step",
        step: {
          action: "select",
          selector,
          value: el.value,
          label: describeElement(el),
        },
      });
    } else if ((tag === "input" || tag === "textarea") && !isSensitiveInput(el)) {
      const type = (el.getAttribute("type") || "").toLowerCase();
      if (type === "checkbox" || type === "radio" || type === "button" || type === "submit") {
        return;
      }
      const selector = computeSelector(el);
      if (!selector) return;
      post({
        type: "recorder_step",
        step: {
          action: "fill",
          selector,
          text: el.value || "",
          label: describeElement(el),
        },
      });
    }
  }

  function onKeydown(e) {
    if (!active || isInsideHud(e.target)) return;
    if (e.key === "Enter" || e.key === "Escape" || e.key === "Tab") {
      if (isSensitiveInput(e.target)) return;
      post({
        type: "recorder_step",
        step: {
          action: "press_key",
          key: e.key,
          label: e.key,
        },
      });
    }
  }

  window.__edgeyStartRecorder = function (initialCount) {
    stepCount = Number(initialCount) || 0;
    if (!active) {
      active = true;
      bind("click", onClick);
      bind("change", onChange);
      bind("keydown", onKeydown);
    }
    ensureHud();
    updateCountText();
  };

  window.__edgeyUpdateRecorderCount = function (n) {
    stepCount = Number(n) || 0;
    updateCountText();
  };

  window.__edgeyStopRecorder = function () {
    active = false;
    unbindAll();
    if (hostEl && hostEl.parentNode) {
      hostEl.parentNode.removeChild(hostEl);
    }
    hostEl = null;
    shadowRoot = null;
    countEl = null;
  };
})();
