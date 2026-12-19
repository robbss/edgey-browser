(() => {
  const existing = document.getElementById("__edgey_reader_host");
  if (existing) {
    const prevOverflow = existing.dataset.prevOverflow || "";
    document.documentElement.style.overflow = prevOverflow;
    existing.remove();
    if (window.__edgeyReaderEsc) {
      window.removeEventListener("keydown", window.__edgeyReaderEsc, true);
      window.__edgeyReaderEsc = null;
    }
    return;
  }

  function scoreBlock(el) {
    const text = (el.innerText || "").trim();
    if (text.length < 220) return -1;
    const ps = el.querySelectorAll("p").length;
    const links = Array.from(el.querySelectorAll("a")).reduce(
      (sum, a) => sum + ((a.innerText || "").length),
      0
    );
    const density = 1 - Math.min(0.85, links / Math.max(1, text.length));
    return (text.length + ps * 140) * density;
  }

  function extractArticle() {
    const direct =
      document.querySelector("article") ||
      document.querySelector("main [role='article']") ||
      document.querySelector("main");
    let best = direct && scoreBlock(direct) > 0 ? direct : null;
    if (!best) {
      let bestScore = 0;
      document.querySelectorAll("div, section").forEach((el) => {
        if (el.children.length > 60) return;
        const s = scoreBlock(el);
        if (s > bestScore) {
          bestScore = s;
          best = el;
        }
      });
    }
    best = best || document.body;

    const clone = best.cloneNode(true);
    clone
      .querySelectorAll("script, style, noscript, iframe, svg, nav, footer, aside, form, button, [role='banner'], [role='navigation'], [aria-hidden='true']")
      .forEach((n) => n.remove());
    clone.querySelectorAll("a").forEach((a) => {
      try {
        if (a.href) a.setAttribute("href", a.href);
        a.setAttribute("target", "_blank");
        a.setAttribute("rel", "noopener noreferrer");
      } catch (_) {}
    });
    clone.querySelectorAll("*").forEach((n) => {
      n.removeAttribute("style");
      n.removeAttribute("class");
    });

    const h1 = document.querySelector("h1");
    const title = (h1 && h1.innerText.trim()) || document.title || location.hostname;
    return { title, html: clone.innerHTML, site: location.hostname.replace(/^www\./, "") };
  }

  const article = extractArticle();
  const host = document.createElement("div");
  host.id = "__edgey_reader_host";
  host.dataset.prevOverflow = document.documentElement.style.overflow || "";
  Object.assign(host.style, {
    position: "fixed",
    inset: "0",
    zIndex: "2147483647",
  });
  const shadow = host.attachShadow({ mode: "open" });

  let fontMode = "sans";
  let fontSize = 18;
  let widthPx = 720;

  shadow.innerHTML = `
    <style>
      :host { all: initial; }
      .backdrop {
        position: fixed;
        inset: 0;
        overflow-y: auto;
        background: #0c0e13;
        color: #e6e9ef;
        padding: 64px 24px 96px;
        font-family: "Segoe UI Variable", "Segoe UI", system-ui, -apple-system, sans-serif;
        -webkit-font-smoothing: antialiased;
        animation: fadeIn 160ms cubic-bezier(0.16, 1, 0.3, 1);
      }
      @keyframes fadeIn {
        from { opacity: 0; transform: translateY(6px); }
        to { opacity: 1; transform: none; }
      }
      .toolbar {
        position: fixed;
        top: 16px;
        right: 20px;
        z-index: 10;
        display: flex;
        align-items: center;
        gap: 4px;
        padding: 4px;
        border-radius: 6px;
        background: #161922;
        border: 1px solid rgba(255, 255, 255, 0.12);
        box-shadow: 0 8px 24px rgba(0, 0, 0, 0.42);
      }
      .tb-btn {
        height: 28px;
        min-width: 28px;
        padding: 0 9px;
        border: 0;
        border-radius: 4px;
        background: transparent;
        color: #cbd5e1;
        font-family: inherit;
        font-size: 12px;
        font-weight: 500;
        cursor: pointer;
        transition: background-color 100ms ease, color 100ms ease;
      }
      .tb-btn:hover { background: rgba(255, 255, 255, 0.1); color: #f8fafc; }
      .wrap {
        margin: 0 auto;
        max-width: var(--w, 720px);
        font-size: var(--fs, 18px);
        line-height: 1.72;
        font-family: var(--ff, "Segoe UI Variable", "Segoe UI", system-ui, sans-serif);
        color: #dfe4ed;
        transition: max-width 150ms cubic-bezier(0.16, 1, 0.3, 1);
      }
      .site {
        font-family: "Cascadia Mono", Consolas, monospace;
        font-size: 12px;
        color: #7c8596;
        margin-bottom: 10px;
      }
      .title {
        font-size: 1.85em;
        line-height: 1.22;
        font-weight: 700;
        color: #f8fafc;
        letter-spacing: -0.02em;
        margin-bottom: 24px;
        padding-bottom: 18px;
        border-bottom: 1px solid rgba(255, 255, 255, 0.09);
      }
      .content p, .content li { margin: 0 0 1em; }
      .content h1, .content h2, .content h3, .content h4 {
        color: #f8fafc;
        line-height: 1.3;
        margin: 1.4em 0 0.5em;
      }
      .content a { color: #cbd5e1; text-decoration: underline; text-decoration-color: rgba(203, 213, 225, 0.45); }
      .content a:hover { color: #f8fafc; }
      .content img { max-width: 100%; height: auto; border-radius: 6px; margin: 16px 0; }
      .content pre, .content code {
        font-family: "Cascadia Mono", Consolas, monospace;
        background: #161922;
        border-radius: 4px;
      }
      .content pre { padding: 14px; overflow-x: auto; font-size: 0.85em; margin: 16px 0; }
      .content code { padding: 1px 5px; font-size: 0.88em; }
      .content blockquote {
        border-left: 2px solid #cbd5e1;
        padding: 4px 0 4px 16px;
        color: #9aa3b2;
        margin: 18px 0;
      }
    </style>
    <div class="toolbar">
      <button class="tb-btn" id="rFont" title="Toggle Serif / Sans">Sans</button>
      <button class="tb-btn" id="rSmaller" title="Smaller text">A-</button>
      <button class="tb-btn" id="rLarger" title="Larger text">A+</button>
      <button class="tb-btn" id="rWidth" title="Cycle reading width">Med</button>
      <button class="tb-btn" id="rClose" title="Exit Reader Mode (Esc)">Close</button>
    </div>
    <div class="backdrop">
      <div class="wrap" id="rWrap">
        <div class="site" id="rSite"></div>
        <div class="title" id="rTitle"></div>
        <div class="content" id="rContent"></div>
      </div>
    </div>
  `;

  const wrap = shadow.getElementById("rWrap");
  shadow.getElementById("rSite").textContent = article.site;
  shadow.getElementById("rTitle").textContent = article.title;
  shadow.getElementById("rContent").innerHTML = article.html;

  function applyPrefs() {
    wrap.style.setProperty("--fs", `${fontSize}px`);
    wrap.style.setProperty("--w", `${widthPx}px`);
    wrap.style.setProperty(
      "--ff",
      fontMode === "serif"
        ? 'Georgia, "Cambria", "Times New Roman", serif'
        : '"Segoe UI Variable", "Segoe UI", system-ui, -apple-system, sans-serif'
    );
    shadow.getElementById("rFont").textContent = fontMode === "serif" ? "Serif" : "Sans";
    shadow.getElementById("rWidth").textContent = widthPx <= 620 ? "Narrow" : widthPx <= 760 ? "Med" : "Wide";
  }

  shadow.getElementById("rFont").addEventListener("click", () => {
    fontMode = fontMode === "sans" ? "serif" : "sans";
    applyPrefs();
  });
  shadow.getElementById("rSmaller").addEventListener("click", () => {
    fontSize = Math.max(14, fontSize - 2);
    applyPrefs();
  });
  shadow.getElementById("rLarger").addEventListener("click", () => {
    fontSize = Math.min(28, fontSize + 2);
    applyPrefs();
  });
  shadow.getElementById("rWidth").addEventListener("click", () => {
    widthPx = widthPx === 600 ? 720 : widthPx === 720 ? 920 : 600;
    applyPrefs();
  });

  function closeReader() {
    document.documentElement.style.overflow = host.dataset.prevOverflow || "";
    host.remove();
    if (window.__edgeyReaderEsc) {
      window.removeEventListener("keydown", window.__edgeyReaderEsc, true);
      window.__edgeyReaderEsc = null;
    }
  }
  shadow.getElementById("rClose").addEventListener("click", closeReader);
  window.__edgeyReaderEsc = (e) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      closeReader();
    }
  };
  window.addEventListener("keydown", window.__edgeyReaderEsc, true);

  document.documentElement.style.overflow = "hidden";
  document.documentElement.appendChild(host);
  applyPrefs();
})();
