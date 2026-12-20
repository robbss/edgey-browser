(() => {
  if (window.__edgeyFormatted) return;
  if (
    location.protocol !== "http:" &&
    location.protocol !== "https:" &&
    location.protocol !== "file:"
  ) {
    return;
  }

  const body = document.body;
  if (!body || body.children.length !== 1) return;
  const pre = body.firstElementChild;
  if (!pre || pre.tagName !== "PRE") return;

  const rawText = pre.textContent || "";
  const trimmed = rawText.trim();
  if (!trimmed) return;

  const contentType = (document.contentType || "").toLowerCase();
  const pathLower = (location.pathname || "").toLowerCase();

  let mode = null;
  let parsedJson = null;

  if (
    contentType.includes("json") ||
    ((trimmed.startsWith("{") || trimmed.startsWith("[")) &&
      trimmed.length <= 2_000_000 &&
      contentType.startsWith("text/plain"))
  ) {
    if (trimmed.length <= 2_000_000) {
      try {
        parsedJson = JSON.parse(trimmed);
        mode = "json";
      } catch (_) {
        // Fall through
      }
    }
  }

  if (
    !mode &&
    rawText.length <= 1_000_000 &&
    (/^text\/(x-)?markdown/.test(contentType) ||
      (contentType === "text/plain" && /\.(md|markdown|mdx)$/.test(pathLower)))
  ) {
    mode = "markdown";
  }

  if (!mode) return;
  window.__edgeyFormatted = true;

  function escHtml(s) {
    return String(s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  function safeUrl(url) {
    const u = String(url || "").trim();
    if (/^(https?:\/\/|mailto:|#|\.{0,2}\/)/i.test(u)) return escHtml(u);
    return "#";
  }

  function copyText(str) {
    try {
      navigator.clipboard.writeText(str);
    } catch (_) {
      const ta = document.createElement("textarea");
      ta.value = str;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      try { document.execCommand("copy"); } catch (__) {}
      ta.remove();
    }
  }

  const style = document.createElement("style");
  style.textContent = `
    html, body {
      margin: 0 !important;
      padding: 0 !important;
      background: #0c0e13 !important;
      color: #e2e8f0 !important;
      font-family: "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif !important;
    }
    .__edgey-fmt-wrap {
      min-height: 100vh;
      background: #0c0e13;
      color: #e2e8f0;
    }
    .__edgey-fmt-bar {
      position: sticky;
      top: 0;
      z-index: 20;
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 9px 16px;
      background: rgba(20, 23, 32, 0.96);
      border-bottom: 1px solid rgba(255, 255, 255, 0.08);
      backdrop-filter: blur(8px);
      font-size: 12px;
    }
    .__edgey-fmt-badge {
      padding: 2px 8px;
      border-radius: 999px;
      background: rgba(16, 185, 129, 0.14);
      border: 1px solid rgba(16, 185, 129, 0.35);
      color: #34d399;
      font-weight: 600;
      letter-spacing: 0.03em;
      font-size: 11px;
    }
    .__edgey-fmt-meta {
      color: #94a3b8;
      margin-right: auto;
      font-size: 11.5px;
    }
    .__edgey-fmt-btn {
      background: #1c212c;
      color: #cbd5e1;
      border: 1px solid rgba(255, 255, 255, 0.1);
      border-radius: 6px;
      padding: 4px 10px;
      font-size: 11.5px;
      cursor: pointer;
      transition: background 120ms ease, color 120ms ease, border-color 120ms ease;
    }
    .__edgey-fmt-btn:hover {
      background: #262d3d;
      color: #f1f5f9;
      border-color: rgba(255, 255, 255, 0.2);
    }
    .__edgey-fmt-btn.active {
      background: rgba(226, 232, 240, 0.14);
      color: #f8fafc;
      border-color: rgba(226, 232, 240, 0.32);
    }
    .__edgey-fmt-search {
      background: #0f1218;
      color: #e2e8f0;
      border: 1px solid rgba(255, 255, 255, 0.12);
      border-radius: 6px;
      padding: 4px 9px;
      font-size: 11.5px;
      width: 190px;
      outline: none;
    }
    .__edgey-fmt-search:focus {
      border-color: rgba(16, 185, 129, 0.55);
    }
    .__edgey-fmt-body {
      padding: 18px 22px 60px;
      font-family: "Cascadia Code", "JetBrains Mono", Consolas, monospace;
      font-size: 13px;
      line-height: 1.55;
    }
    .__edgey-fmt-toast {
      position: fixed;
      bottom: 18px;
      right: 18px;
      background: #161922;
      color: #34d399;
      border: 1px solid rgba(16, 185, 129, 0.4);
      border-radius: 8px;
      padding: 7px 12px;
      font-size: 12px;
      font-family: "Segoe UI", system-ui, sans-serif;
      box-shadow: 0 8px 24px rgba(0, 0, 0, 0.45);
      opacity: 0;
      transform: translateY(6px);
      transition: opacity 160ms ease, transform 160ms ease;
      pointer-events: none;
    }
    .__edgey-fmt-toast.show {
      opacity: 1;
      transform: translateY(0);
    }
    .__ej-line { white-space: pre-wrap; word-break: break-word; }
    .__ej-children {
      padding-left: 18px;
      border-left: 1px solid rgba(255, 255, 255, 0.06);
      margin-left: 5px;
    }
    .__ej-node.collapsed > .__ej-children { display: none; }
    .__ej-node.collapsed > .__ej-close { display: none; }
    .__ej-toggle {
      display: inline-block;
      width: 14px;
      margin-left: -14px;
      color: #64748b;
      cursor: pointer;
      user-select: none;
      text-align: center;
      font-size: 10px;
    }
    .__ej-toggle:hover { color: #e2e8f0; }
    .__ej-summary {
      color: #64748b;
      font-style: italic;
      font-size: 11.5px;
      display: none;
      cursor: pointer;
    }
    .__ej-node.collapsed > .__ej-head .__ej-summary { display: inline; }
    .__ej-key {
      color: #93c5fd;
      cursor: pointer;
      border-radius: 3px;
    }
    .__ej-key:hover {
      background: rgba(147, 197, 253, 0.14);
      text-decoration: underline;
    }
    .__ej-str { color: #86efac; }
    .__ej-num { color: #fbbf24; }
    .__ej-bool { color: #c4b5fd; font-weight: 600; }
    .__ej-null { color: #94a3b8; font-style: italic; }
    .__ej-punct { color: #64748b; }
    .__ej-hidden { display: none !important; }
    .__emd-body {
      max-width: 820px;
      margin: 0 auto;
      padding: 28px 28px 80px;
      font-family: "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif;
      font-size: 15px;
      line-height: 1.68;
      color: #cbd5e1;
    }
    .__emd-body h1, .__emd-body h2, .__emd-body h3, .__emd-body h4, .__emd-body h5, .__emd-body h6 {
      color: #f1f5f9;
      margin: 1.35em 0 0.55em;
      line-height: 1.3;
      font-weight: 600;
    }
    .__emd-body h1 { font-size: 1.9em; border-bottom: 1px solid rgba(255,255,255,0.09); padding-bottom: 0.3em; }
    .__emd-body h2 { font-size: 1.45em; border-bottom: 1px solid rgba(255,255,255,0.07); padding-bottom: 0.2em; }
    .__emd-body h3 { font-size: 1.2em; }
    .__emd-body p { margin: 0.7em 0; }
    .__emd-body a { color: #34d399; text-decoration: none; border-bottom: 1px solid rgba(52,211,153,0.35); }
    .__emd-body a:hover { border-bottom-color: #34d399; }
    .__emd-body code {
      font-family: "Cascadia Code", Consolas, monospace;
      font-size: 0.88em;
      background: #161922;
      color: #e2e8f0;
      padding: 2px 5px;
      border-radius: 4px;
      border: 1px solid rgba(255,255,255,0.07);
    }
    .__emd-body pre {
      background: #101217;
      border: 1px solid rgba(255,255,255,0.08);
      border-radius: 8px;
      padding: 13px 16px;
      overflow-x: auto;
      margin: 1em 0;
    }
    .__emd-body pre code {
      background: none;
      border: none;
      padding: 0;
      font-size: 13px;
      line-height: 1.5;
    }
    .__emd-body blockquote {
      margin: 0.9em 0;
      padding: 4px 14px;
      border-left: 3px solid #10b981;
      background: rgba(16, 185, 129, 0.06);
      color: #94a3b8;
      border-radius: 0 6px 6px 0;
    }
    .__emd-body ul, .__emd-body ol { padding-left: 24px; margin: 0.6em 0; }
    .__emd-body li { margin: 0.25em 0; }
    .__emd-body hr { border: none; border-top: 1px solid rgba(255,255,255,0.1); margin: 1.5em 0; }
    .__emd-body table {
      width: 100%;
      border-collapse: collapse;
      margin: 1em 0;
      font-size: 13.5px;
    }
    .__emd-body th, .__emd-body td {
      border: 1px solid rgba(255,255,255,0.1);
      padding: 7px 11px;
      text-align: left;
    }
    .__emd-body th {
      background: #161922;
      color: #f1f5f9;
      font-weight: 600;
    }
    .__edgey-raw-pre {
      margin: 0;
      padding: 18px 22px 60px;
      background: #0c0e13;
      color: #cbd5e1;
      font-family: "Cascadia Code", Consolas, monospace;
      font-size: 13px;
      white-space: pre-wrap;
      word-break: break-word;
    }
  `;
  (document.head || document.documentElement).appendChild(style);

  const wrap = document.createElement("div");
  wrap.className = "__edgey-fmt-wrap";
  const bar = document.createElement("div");
  bar.className = "__edgey-fmt-bar";
  const badge = document.createElement("span");
  badge.className = "__edgey-fmt-badge";
  badge.textContent = mode === "json" ? "JSON" : "MARKDOWN";
  const meta = document.createElement("span");
  meta.className = "__edgey-fmt-meta";
  const kb = (rawText.length / 1024).toFixed(1);
  meta.textContent = `${kb} KB`;

  const toast = document.createElement("div");
  toast.className = "__edgey-fmt-toast";
  let toastTimer = null;
  function flashToast(msg) {
    toast.textContent = msg;
    toast.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toast.classList.remove("show"), 1600);
  }

  bar.appendChild(badge);
  bar.appendChild(meta);

  pre.classList.add("__edgey-raw-pre");
  pre.style.display = "none";

  const contentHost = document.createElement("div");

  let showRaw = false;
  const toggleRawBtn = document.createElement("button");
  toggleRawBtn.className = "__edgey-fmt-btn";
  toggleRawBtn.textContent = "Raw";
  toggleRawBtn.addEventListener("click", () => {
    showRaw = !showRaw;
    contentHost.style.display = showRaw ? "none" : "";
    pre.style.display = showRaw ? "block" : "none";
    toggleRawBtn.textContent = showRaw ? "Formatted" : "Raw";
    toggleRawBtn.classList.toggle("active", showRaw);
  });

  if (mode === "json") {
    contentHost.className = "__edgey-fmt-body";

    const search = document.createElement("input");
    search.className = "__edgey-fmt-search";
    search.type = "search";
    search.placeholder = "Filter keys or values…";

    const expandBtn = document.createElement("button");
    expandBtn.className = "__edgey-fmt-btn";
    expandBtn.textContent = "Expand All";
    expandBtn.addEventListener("click", () => {
      contentHost.querySelectorAll(".__ej-node.collapsed").forEach((n) => n.classList.remove("collapsed"));
    });

    const collapseBtn = document.createElement("button");
    collapseBtn.className = "__edgey-fmt-btn";
    collapseBtn.textContent = "Collapse All";
    collapseBtn.addEventListener("click", () => {
      contentHost.querySelectorAll(".__ej-node").forEach((n, i) => {
        if (i > 0) n.classList.add("collapsed");
      });
    });

    const copyBtn = document.createElement("button");
    copyBtn.className = "__edgey-fmt-btn";
    copyBtn.textContent = "Copy JSON";
    copyBtn.addEventListener("click", () => {
      copyText(JSON.stringify(parsedJson, null, 2));
      flashToast("Copied formatted JSON");
    });

    bar.appendChild(search);
    bar.appendChild(expandBtn);
    bar.appendChild(collapseBtn);
    bar.appendChild(copyBtn);
    bar.appendChild(toggleRawBtn);

    function childPath(base, key, isArray) {
      if (isArray) return `${base}[${key}]`;
      if (/^[A-Za-z_$][A-Za-z0-9_$]*$/.test(key)) return `${base}.${key}`;
      return `${base}[${JSON.stringify(key)}]`;
    }

    function renderNode(val, key, path, isLast, depth, isArrayItem) {
      const hasKey = key !== null && !isArrayItem;
      const comma = isLast ? "" : ",";

      if (val === null || typeof val !== "object") {
        const line = document.createElement("div");
        line.className = "__ej-line";
        if (hasKey) {
          const kSpan = document.createElement("span");
          kSpan.className = "__ej-key";
          kSpan.textContent = JSON.stringify(key);
          kSpan.title = `Copy path: ${path}`;
          kSpan.addEventListener("click", () => {
            copyText(path);
            flashToast(`Copied ${path}`);
          });
          line.appendChild(kSpan);
          const colon = document.createElement("span");
          colon.className = "__ej-punct";
          colon.textContent = ": ";
          line.appendChild(colon);
        }
        const vSpan = document.createElement("span");
        if (val === null) {
          vSpan.className = "__ej-null";
          vSpan.textContent = "null";
        } else if (typeof val === "string") {
          vSpan.className = "__ej-str";
          vSpan.textContent = JSON.stringify(val);
        } else if (typeof val === "number") {
          vSpan.className = "__ej-num";
          vSpan.textContent = String(val);
        } else {
          vSpan.className = "__ej-bool";
          vSpan.textContent = String(val);
        }
        line.appendChild(vSpan);
        if (comma) {
          const c = document.createElement("span");
          c.className = "__ej-punct";
          c.textContent = comma;
          line.appendChild(c);
        }
        return line;
      }

      const isArr = Array.isArray(val);
      const keys = isArr ? val : Object.keys(val);
      const count = keys.length;
      const openCh = isArr ? "[" : "{";
      const closeCh = isArr ? "]" : "}";

      const node = document.createElement("div");
      node.className = "__ej-node";
      if (depth >= 3 && count > 8) {
        node.classList.add("collapsed");
      }

      const head = document.createElement("div");
      head.className = "__ej-head __ej-line";

      if (count > 0) {
        const tog = document.createElement("span");
        tog.className = "__ej-toggle";
        tog.textContent = "▼";
        tog.addEventListener("click", () => {
          const collapsed = node.classList.toggle("collapsed");
          tog.textContent = collapsed ? "▶" : "▼";
        });
        if (node.classList.contains("collapsed")) tog.textContent = "▶";
        head.appendChild(tog);
      }

      if (hasKey) {
        const kSpan = document.createElement("span");
        kSpan.className = "__ej-key";
        kSpan.textContent = JSON.stringify(key);
        kSpan.title = `Copy path: ${path}`;
        kSpan.addEventListener("click", () => {
          copyText(path);
          flashToast(`Copied ${path}`);
        });
        head.appendChild(kSpan);
        const colon = document.createElement("span");
        colon.className = "__ej-punct";
        colon.textContent = ": ";
        head.appendChild(colon);
      }

      const op = document.createElement("span");
      op.className = "__ej-punct";
      op.textContent = count === 0 ? `${openCh}${closeCh}${comma}` : openCh;
      head.appendChild(op);

      if (count > 0) {
        const sum = document.createElement("span");
        sum.className = "__ej-summary";
        sum.textContent = isArr ? ` ${count} items ${closeCh}${comma}` : ` ${count} keys ${closeCh}${comma}`;
        sum.addEventListener("click", () => {
          node.classList.remove("collapsed");
          const tog = head.querySelector(".__ej-toggle");
          if (tog) tog.textContent = "▼";
        });
        head.appendChild(sum);
      }

      node.appendChild(head);

      if (count > 0) {
        const children = document.createElement("div");
        children.className = "__ej-children";
        for (let i = 0; i < count; i++) {
          const last = i === count - 1;
          if (isArr) {
            children.appendChild(
              renderNode(val[i], null, childPath(path, i, true), last, depth + 1, true)
            );
          } else {
            const k = keys[i];
            children.appendChild(
              renderNode(val[k], k, childPath(path, k, false), last, depth + 1, false)
            );
          }
        }
        node.appendChild(children);

        const close = document.createElement("div");
        close.className = "__ej-close __ej-punct";
        close.textContent = `${closeCh}${comma}`;
        node.appendChild(close);
      }

      return node;
    }

    contentHost.appendChild(renderNode(parsedJson, null, "$", true, 0, false));

    let filterTimer = null;
    search.addEventListener("input", () => {
      clearTimeout(filterTimer);
      filterTimer = setTimeout(() => {
        const q = search.value.trim().toLowerCase();
        const nodes = contentHost.querySelectorAll(".__ej-line, .__ej-node");
        if (!q) {
          nodes.forEach((el) => el.classList.remove("__ej-hidden"));
          return;
        }
        contentHost.querySelectorAll(".__ej-children > div").forEach((el) => {
          const match = (el.textContent || "").toLowerCase().includes(q);
          el.classList.toggle("__ej-hidden", !match);
          if (match && el.classList.contains("__ej-node")) {
            el.classList.remove("collapsed");
          }
        });
      }, 120);
    });
  } else {
    contentHost.className = "__emd-body";
    const copyBtn = document.createElement("button");
    copyBtn.className = "__edgey-fmt-btn";
    copyBtn.textContent = "Copy Raw";
    copyBtn.addEventListener("click", () => {
      copyText(rawText);
      flashToast("Copied Markdown");
    });
    bar.appendChild(copyBtn);
    bar.appendChild(toggleRawBtn);

    function renderInline(text) {
      let s = escHtml(text);
      const codeSlots = [];
      s = s.replace(/`([^`]+)`/g, (_, code) => {
        const idx = codeSlots.length;
        codeSlots.push(`<code>${code}</code>`);
        return `\u0000C${idx}\u0000`;
      });
      s = s.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_, label, url) => {
        return `<a href="${safeUrl(url)}" target="_blank" rel="noopener noreferrer">${label}</a>`;
      });
      s = s.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
      s = s.replace(/\*([^*]+)\*/g, "<em>$1</em>");
      s = s.replace(/\u0000C(\d+)\u0000/g, (_, i) => codeSlots[Number(i)] || "");
      return s;
    }

    function renderMarkdown(md) {
      const lines = md.replace(/\r\n/g, "\n").split("\n");
      const out = [];
      let i = 0;
      while (i < lines.length) {
        const line = lines[i];

        if (/^```/.test(line.trim())) {
          const code = [];
          i++;
          while (i < lines.length && !/^```/.test(lines[i].trim())) {
            code.push(escHtml(lines[i]));
            i++;
          }
          i++;
          out.push(`<pre><code>${code.join("\n")}</code></pre>`);
          continue;
        }

        if (/^\s*([-*_])\1{2,}\s*$/.test(line)) {
          out.push("<hr />");
          i++;
          continue;
        }

        const heading = line.match(/^(#{1,6})\s+(.*)$/);
        if (heading) {
          const lvl = heading[1].length;
          out.push(`<h${lvl}>${renderInline(heading[2].trim())}</h${lvl}>`);
          i++;
          continue;
        }

        if (/^\|.+\|\s*$/.test(line) && i + 1 < lines.length && /^\|[\s:|-]+\|\s*$/.test(lines[i + 1])) {
          const splitRow = (r) =>
            r.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => c.trim());
          const headers = splitRow(line);
          i += 2;
          const rows = [];
          while (i < lines.length && /^\|.+\|\s*$/.test(lines[i])) {
            rows.push(splitRow(lines[i]));
            i++;
          }
          let html = "<table><thead><tr>";
          for (const h of headers) html += `<th>${renderInline(h)}</th>`;
          html += "</tr></thead><tbody>";
          for (const r of rows) {
            html += "<tr>";
            for (const c of r) html += `<td>${renderInline(c)}</td>`;
            html += "</tr>";
          }
          html += "</tbody></table>";
          out.push(html);
          continue;
        }

        if (/^>\s?/.test(line)) {
          const qLines = [];
          while (i < lines.length && /^>\s?/.test(lines[i])) {
            qLines.push(renderInline(lines[i].replace(/^>\s?/, "")));
            i++;
          }
          out.push(`<blockquote>${qLines.join("<br />")}</blockquote>`);
          continue;
        }

        if (/^\s*[-*+]\s+/.test(line)) {
          const items = [];
          while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
            items.push(`<li>${renderInline(lines[i].replace(/^\s*[-*+]\s+/, ""))}</li>`);
            i++;
          }
          out.push(`<ul>${items.join("")}</ul>`);
          continue;
        }

        if (/^\s*\d+\.\s+/.test(line)) {
          const items = [];
          while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i])) {
            items.push(`<li>${renderInline(lines[i].replace(/^\s*\d+\.\s+/, ""))}</li>`);
            i++;
          }
          out.push(`<ol>${items.join("")}</ol>`);
          continue;
        }

        if (!line.trim()) {
          i++;
          continue;
        }

        const pLines = [];
        while (
          i < lines.length &&
          lines[i].trim() &&
          !/^(#{1,6}\s+|```|>\s?|\s*[-*+]\s+|\s*\d+\.\s+|\|.+\|)/.test(lines[i])
        ) {
          pLines.push(renderInline(lines[i]));
          i++;
        }
        out.push(`<p>${pLines.join("<br />")}</p>`);
      }
      return out.join("\n");
    }

    contentHost.innerHTML = renderMarkdown(rawText);
  }

  wrap.appendChild(bar);
  wrap.appendChild(contentHost);
  wrap.appendChild(pre);
  wrap.appendChild(toast);
  body.appendChild(wrap);
})();
