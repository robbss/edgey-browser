(() => {
  if (window.__edgeyZapperActive) {
    if (window.__edgeyStopZapper) window.__edgeyStopZapper();
    return;
  }
  window.__edgeyZapperActive = true;

  const overlay = document.createElement("div");
  overlay.id = "__edgey_zapper_overlay";
  Object.assign(overlay.style, {
    position: "fixed",
    pointerEvents: "none",
    zIndex: "2147483646",
    border: "2px solid #cbd5e1",
    background: "rgba(203, 213, 225, 0.14)",
    borderRadius: "4px",
    transition: "all 60ms cubic-bezier(0.16, 1, 0.3, 1)",
    display: "none",
  });

  const hud = document.createElement("div");
  hud.id = "__edgey_zapper_hud";
  Object.assign(hud.style, {
    position: "fixed",
    left: "16px",
    bottom: "16px",
    zIndex: "2147483647",
    padding: "8px 12px",
    borderRadius: "6px",
    background: "#161922",
    color: "#f1f5f9",
    border: "1px solid rgba(203, 213, 225, 0.35)",
    boxShadow: "0 8px 28px rgba(0, 0, 0, 0.48)",
    fontFamily: '"Segoe UI Variable", "Segoe UI", system-ui, sans-serif',
    fontSize: "12px",
    display: "flex",
    flexDirection: "column",
    gap: "2px",
    maxWidth: "420px",
    pointerEvents: "none",
  });
  const hudTitle = document.createElement("div");
  hudTitle.textContent = "Element Zapper · Click to hide · Shift+Click for more · Esc to exit";
  hudTitle.style.fontWeight = "600";
  const hudSel = document.createElement("div");
  hudSel.textContent = "Hover any element…";
  hudSel.style.fontFamily = '"Cascadia Mono", Consolas, monospace';
  hudSel.style.fontSize = "11px";
  hudSel.style.color = "#94a3b8";
  hudSel.style.overflow = "hidden";
  hudSel.style.textOverflow = "ellipsis";
  hudSel.style.whiteSpace = "nowrap";
  hud.appendChild(hudTitle);
  hud.appendChild(hudSel);

  document.documentElement.appendChild(overlay);
  document.documentElement.appendChild(hud);

  let currentEl = null;

  function cssEscape(s) {
    return window.CSS && CSS.escape ? CSS.escape(s) : String(s).replace(/([^\w-])/g, "\\$1");
  }

  function buildSelector(el) {
    if (!el || el === document.body || el === document.documentElement) return "";
    if (el.id && !/^\d/.test(el.id)) {
      return `#${cssEscape(el.id)}`;
    }
    const parts = [];
    let cur = el;
    let depth = 0;
    while (cur && cur !== document.body && cur !== document.documentElement && depth < 4) {
      let part = cur.tagName.toLowerCase();
      if (cur.id && !/^\d/.test(cur.id)) {
        parts.unshift(`#${cssEscape(cur.id)}`);
        break;
      }
      const classes = Array.from(cur.classList || [])
        .filter((c) => c && c.length < 36 && !/^(is-|js-|active|hover|focus)/.test(c))
        .slice(0, 2);
      if (classes.length) {
        part += classes.map((c) => `.${cssEscape(c)}`).join("");
      } else if (cur.parentElement) {
        const sibs = Array.from(cur.parentElement.children).filter((s) => s.tagName === cur.tagName);
        if (sibs.length > 1) {
          part += `:nth-of-type(${sibs.indexOf(cur) + 1})`;
        }
      }
      parts.unshift(part);
      const test = parts.join(" > ");
      try {
        if (document.querySelectorAll(test).length === 1) return test;
      } catch (_) {}
      cur = cur.parentElement;
      depth++;
    }
    return parts.join(" > ");
  }

  function onMove(e) {
    const el = e.target;
    if (!el || el === overlay || el === hud || hud.contains(el) || el === document.body || el === document.documentElement) {
      overlay.style.display = "none";
      currentEl = null;
      return;
    }
    currentEl = el;
    const r = el.getBoundingClientRect();
    overlay.style.display = "block";
    overlay.style.left = `${r.left}px`;
    overlay.style.top = `${r.top}px`;
    overlay.style.width = `${r.width}px`;
    overlay.style.height = `${r.height}px`;
    hudSel.textContent = buildSelector(el) || el.tagName.toLowerCase();
  }

  function cleanup() {
    window.__edgeyZapperActive = false;
    window.__edgeyStopZapper = null;
    window.removeEventListener("mousemove", onMove, true);
    window.removeEventListener("click", onClick, true);
    window.removeEventListener("mousedown", onBlock, true);
    window.removeEventListener("keydown", onKey, true);
    overlay.remove();
    hud.remove();
  }

  function onBlock(e) {
    e.preventDefault();
    e.stopPropagation();
  }

  function onClick(e) {
    e.preventDefault();
    e.stopPropagation();
    const target = currentEl || e.target;
    const sel = buildSelector(target);
    if (sel) {
      try {
        target.style.setProperty("display", "none", "important");
      } catch (_) {}
      try {
        if (window.chrome && window.chrome.webview) {
          window.chrome.webview.postMessage(JSON.stringify({ type: "zapper_add_rule", selector: sel }));
        }
      } catch (_) {}
    }
    if (!e.shiftKey) {
      cleanup();
    } else {
      overlay.style.display = "none";
      currentEl = null;
    }
  }

  function onKey(e) {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      cleanup();
    }
  }

  window.__edgeyStopZapper = cleanup;
  window.addEventListener("mousemove", onMove, true);
  window.addEventListener("click", onClick, true);
  window.addEventListener("mousedown", onBlock, true);
  window.addEventListener("keydown", onKey, true);
})();
