(() => {
  "use strict";

  const BUCKET_SIZE = 500;
  const ROW_HEIGHT = 22;
  const GRID_ROW_HEIGHT = 28;
  const RAW_LINE_HEIGHT = 20;
  const MAX_SCROLL_H = 10_000_000;
  const LARGE_FILE_BYTES = 1_500_000;
  const RAW_VIRTUAL_THRESHOLD = 256 * 1024;
  const MAX_PRETTY_COPY_BYTES = 10_000_000;
  const MAX_EXPORT_ROWS = 50_000;
  const MAX_EXPAND_ROWS = 100_000;
  const MD_CHUNK_SIZE = 40;
  const MD_SYNC_CHUNKS = 3;

  // --- Shared pure helpers ---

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

  function formatBytes(n) {
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / (1024 * 1024)).toFixed(2)} MB`;
  }

  function formatNum(n) {
    return Number(n).toLocaleString("en-US");
  }

  function firstNonWsChar(text) {
    const len = text.length;
    for (let i = 0; i < len; i++) {
      const c = text.charCodeAt(i);
      if (c !== 32 && c !== 9 && c !== 10 && c !== 13 && c !== 0xfeff) {
        return text[i];
      }
    }
    return "";
  }

  function childJsonPath(base, key, isArray) {
    if (isArray) return `${base}[${key}]`;
    const ks = String(key);
    if (/^[A-Za-z_$][A-Za-z0-9_$]*$/.test(ks)) return `${base}.${ks}`;
    return `${base}[${JSON.stringify(ks)}]`;
  }

  function detectMode(contentType, pathLower, headText) {
    const ct = (contentType || "").toLowerCase();
    const pl = (pathLower || "").toLowerCase();
    const first = firstNonWsChar(headText || "");

    if (
      ct.includes("json") ||
      ct.includes("ndjson") ||
      ct.includes("jsonlines") ||
      /\.(json|jsonl|ndjson|geojson|map)$/.test(pl)
    ) {
      return /\.(jsonl|ndjson)$/.test(pl) || ct.includes("ndjson") || ct.includes("jsonlines")
        ? "jsonl"
        : "json";
    }
    if (/text\/(csv|tab-separated-values|tsv)|application\/csv/.test(ct) || /\.(csv|tsv)$/.test(pl)) {
      return "csv";
    }
    if (/^text\/(x-)?markdown/.test(ct)) {
      return "markdown";
    }
    if (ct.startsWith("text/plain") || !ct) {
      if (/\.(md|markdown|mdx)$/.test(pl)) return "markdown";
      if (first === "{" || first === "[") return "json";
    }
    return null;
  }

  // --- RFC-4180 CSV helpers ---

  function growInt32(arr, needed) {
    if (needed <= arr.length) return arr;
    let cap = arr.length;
    while (cap < needed) cap *= 2;
    const next = new Int32Array(cap);
    next.set(arr);
    return next;
  }

  function countFieldsInLine(text, start, end, delimCode) {
    let fields = 1;
    let inQuotes = false;
    for (let i = start; i < end; i++) {
      const c = text.charCodeAt(i);
      if (c === 34) {
        if (inQuotes && i + 1 < end && text.charCodeAt(i + 1) === 34) {
          i++;
        } else {
          inQuotes = !inQuotes;
        }
      } else if (!inQuotes && c === delimCode) {
        fields++;
      }
    }
    return fields;
  }

  function indexCsvRange(text, state, maxChars) {
    const len = text.length;
    const delim = state.delimCode;
    let i = state.pos;
    const limit = Math.min(len, i + maxChars);
    let inQuotes = state.inQuotes;
    let rowStart = state.rowStart;
    let starts = state.starts;
    let ends = state.ends;
    let count = state.count;

    while (i < limit || (inQuotes && i < len && i < limit + 65536)) {
      const c = text.charCodeAt(i);
      if (c === 34) {
        if (inQuotes && i + 1 < len && text.charCodeAt(i + 1) === 34) {
          i += 2;
          continue;
        }
        inQuotes = !inQuotes;
        i++;
        continue;
      }
      if (!inQuotes && (c === 10 || c === 13)) {
        let rowEnd = i;
        if (c === 13 && i + 1 < len && text.charCodeAt(i + 1) === 10) {
          i += 2;
        } else {
          i++;
        }
        // Avoid trailing blank row after final newline if nothing follows
        if (rowStart === rowEnd && i === len) {
          rowStart = i;
          continue;
        }
        if (count >= starts.length) {
          starts = growInt32(starts, count + 1);
          ends = growInt32(ends, count + 1);
        }
        starts[count] = rowStart;
        ends[count] = rowEnd;
        count++;
        rowStart = i;
        continue;
      }
      i++;
    }

    // Keep state for incremental continuation
    void delim;
    state.pos = i;
    state.inQuotes = inQuotes;
    state.rowStart = rowStart;
    state.starts = starts;
    state.ends = ends;
    state.count = count;

    if (i >= len) {
      if (rowStart < len) {
        if (count >= starts.length) {
          starts = growInt32(starts, count + 1);
          ends = growInt32(ends, count + 1);
        }
        starts[count] = rowStart;
        ends[count] = len;
        count++;
        state.count = count;
      }
      state.done = true;
    }
  }

  function indexCsvRowsSync(text, delimChar) {
    const state = {
      delimCode: (delimChar || ",").charCodeAt(0),
      pos: 0,
      inQuotes: false,
      rowStart: 0,
      starts: new Int32Array(Math.max(1024, Math.min(262144, (text.length >> 6) + 64))),
      ends: new Int32Array(Math.max(1024, Math.min(262144, (text.length >> 6) + 64))),
      count: 0,
      done: false,
    };
    while (!state.done) {
      indexCsvRange(text, state, text.length + 1);
    }
    return {
      starts: state.starts.subarray(0, state.count),
      ends: state.ends.subarray(0, state.count),
      count: state.count,
    };
  }

  function detectCsvDelimiter(text, pathLower, contentType) {
    const pl = (pathLower || "").toLowerCase();
    const ct = (contentType || "").toLowerCase();
    if (/\.tsv$/.test(pl) || ct.includes("tab-separated-values") || ct.includes("tsv")) {
      return "\t";
    }
    const sample = text.slice(0, Math.min(text.length, 65536));
    const idx = indexCsvRowsSync(sample, ",");
    const nRows = Math.min(idx.count, 20);
    if (nRows === 0) return ",";

    const candidates = [",", "\t", ";", "|"];
    let bestDelim = ",";
    let bestScore = -1;

    for (const d of candidates) {
      const code = d.charCodeAt(0);
      const counts = [];
      for (let r = 0; r < nRows; r++) {
        const s = idx.starts[r];
        const e = idx.ends[r];
        if (e <= s) continue;
        counts.push(countFieldsInLine(sample, s, e, code));
      }
      if (counts.length === 0) continue;
      const freq = new Map();
      let modeCount = 1;
      let modeFreq = 0;
      for (const c of counts) {
        const next = (freq.get(c) || 0) + 1;
        freq.set(c, next);
        if (next > modeFreq || (next === modeFreq && c > modeCount)) {
          modeFreq = next;
          modeCount = c;
        }
      }
      if (modeCount < 2) continue;
      const consistency = modeFreq / counts.length;
      const score = consistency * 1000 + Math.min(modeCount, 200) * 2 + (d === "," ? 0.5 : 0);
      if (score > bestScore) {
        bestScore = score;
        bestDelim = d;
      }
    }
    return bestDelim;
  }

  function parseCsvRow(text, start, end, delimChar) {
    const dCode = (delimChar || ",").charCodeAt(0);
    const row = [];
    let i = start;
    while (i <= end) {
      if (i < end && text.charCodeAt(i) === 34) {
        // Quoted field
        i++;
        let field = "";
        let segStart = i;
        while (i < end) {
          const c = text.charCodeAt(i);
          if (c === 34) {
            if (i + 1 < end && text.charCodeAt(i + 1) === 34) {
              field += text.slice(segStart, i) + '"';
              i += 2;
              segStart = i;
              continue;
            }
            field += text.slice(segStart, i);
            i++;
            break;
          }
          i++;
        }
        // Skip anything trailing before delimiter
        while (i < end && text.charCodeAt(i) !== dCode) i++;
        row.push(field);
        if (i >= end) break;
        i++; // consume delimiter
        if (i === end) {
          row.push("");
          break;
        }
      } else {
        let nextDelim = i;
        while (nextDelim < end && text.charCodeAt(nextDelim) !== dCode) {
          nextDelim++;
        }
        row.push(text.slice(i, nextDelim));
        if (nextDelim >= end) break;
        i = nextDelim + 1;
        if (i === end) {
          row.push("");
          break;
        }
      }
    }
    return row;
  }

  // --- JSONL & Bucketed Virtual JSON Tree helpers ---

  function tryParseJsonLinesSync(text, maxLines) {
    const out = [];
    const len = text.length;
    let i = 0;
    let validCount = 0;
    while (i < len) {
      let end = text.indexOf("\n", i);
      if (end === -1) end = len;
      let lineEnd = end;
      if (lineEnd > i && text.charCodeAt(lineEnd - 1) === 13) lineEnd--;
      let ls = i;
      while (ls < lineEnd && (text.charCodeAt(ls) === 32 || text.charCodeAt(ls) === 9)) ls++;
      if (ls < lineEnd) {
        try {
          const obj = JSON.parse(text.slice(ls, lineEnd));
          out.push(obj);
          validCount++;
        } catch (_) {
          return null;
        }
        if (maxLines && validCount >= maxLines) return out;
      }
      i = end + 1;
    }
    return validCount >= 1 ? out : null;
  }

  function bucketSpan(total) {
    let span = BUCKET_SIZE;
    while (Math.ceil(total / span) > BUCKET_SIZE) {
      span *= BUCKET_SIZE;
    }
    return span;
  }

  function buildJsonRows(rootVal, expandedSet, opts) {
    const maxRows = (opts && opts.maxRows) || MAX_EXPAND_ROWS;
    const rows = [];
    let truncated = false;

    function pushBucketChildren(container, isArr, keys, basePath, depth, rangeStart, rangeEnd, parentCloseComma) {
      const total = rangeEnd - rangeStart;
      if (total > BUCKET_SIZE) {
        const span = bucketSpan(total);
        for (let bStart = rangeStart; bStart < rangeEnd; bStart += span) {
          if (rows.length >= maxRows) {
            truncated = true;
            return;
          }
          const bEnd = Math.min(rangeEnd, bStart + span);
          const bKey = `${basePath}#${bStart}:${bEnd - 1}`;
          const bExpanded = expandedSet.has(bKey);
          rows.push({
            kind: "bucket",
            depth,
            id: bKey,
            path: basePath,
            label: `[${bStart} … ${bEnd - 1}]`,
            count: bEnd - bStart,
            expanded: bExpanded,
          });
          if (bExpanded) {
            pushBucketChildren(container, isArr, keys, basePath, depth + 1, bStart, bEnd, parentCloseComma);
          }
        }
        return;
      }

      for (let i = rangeStart; i < rangeEnd; i++) {
        if (rows.length >= maxRows) {
          truncated = true;
          return;
        }
        const isLast = i === (isArr ? container.length : keys.length) - 1;
        if (isArr) {
          visit(container[i], String(i), childJsonPath(basePath, i, true), depth, isLast, true);
        } else {
          const k = keys[i];
          visit(container[k], k, childJsonPath(basePath, k, false), depth, isLast, false);
        }
      }
    }

    function visit(val, key, path, depth, isLast, isArrayItem) {
      if (rows.length >= maxRows) {
        truncated = true;
        return;
      }
      const hasKey = key !== null && !isArrayItem;
      const comma = isLast ? "" : ",";

      if (val === null || typeof val !== "object") {
        rows.push({
          kind: "prim",
          depth,
          id: path,
          path,
          key: hasKey ? key : null,
          arrayIdx: isArrayItem ? key : null,
          value: val,
          comma,
        });
        return;
      }

      const isArr = Array.isArray(val);
      const keys = isArr ? null : Object.keys(val);
      const count = isArr ? val.length : keys.length;
      const expanded = count > 0 && expandedSet.has(path);

      rows.push({
        kind: "open",
        depth,
        id: path,
        path,
        key: hasKey ? key : null,
        arrayIdx: isArrayItem ? key : null,
        isArr,
        count,
        value: val,
        expanded,
        comma,
      });

      if (expanded) {
        pushBucketChildren(val, isArr, keys, path, depth + 1, 0, count, comma);
        if (rows.length < maxRows) {
          rows.push({
            kind: "close",
            depth,
            id: `${path}__close`,
            path,
            isArr,
            comma,
          });
        }
      }
    }

    visit(rootVal, null, "$", 0, true, false);
    return { rows, truncated };
  }

  function ancestorPathsForReveal(rootVal, targetPath) {
    // Parse paths like $.a.b[123]["weird.key"] into segments
    const segs = [];
    let i = 1; // skip leading $
    const len = targetPath.length;
    while (i < len) {
      const ch = targetPath[i];
      if (ch === ".") {
        i++;
        let start = i;
        while (i < len && targetPath[i] !== "." && targetPath[i] !== "[") i++;
        segs.push({ type: "key", value: targetPath.slice(start, i) });
      } else if (ch === "[") {
        i++;
        if (targetPath[i] === '"') {
          let end = i + 1;
          while (end < len) {
            if (targetPath[end] === "\\") {
              end += 2;
              continue;
            }
            if (targetPath[end] === '"') break;
            end++;
          }
          let parsed = targetPath.slice(i + 1, end);
          try {
            parsed = JSON.parse(targetPath.slice(i, end + 1));
          } catch (_) {}
          segs.push({ type: "key", value: parsed });
          i = end + 2; // skip "]
        } else {
          const end = targetPath.indexOf("]", i);
          segs.push({ type: "idx", value: Number(targetPath.slice(i, end)) });
          i = end + 1;
        }
      } else {
        break;
      }
    }

    const toExpand = ["$"];
    let cur = rootVal;
    let curPath = "$";
    for (let s = 0; s < segs.length; s++) {
      if (cur === null || typeof cur !== "object") break;
      const seg = segs[s];
      const isArr = Array.isArray(cur);
      const count = isArr ? cur.length : Object.keys(cur).length;
      const childIdx = isArr ? seg.value : Object.keys(cur).indexOf(seg.value);
      if (childIdx >= 0 && count > BUCKET_SIZE) {
        let rStart = 0;
        let rEnd = count;
        while (rEnd - rStart > BUCKET_SIZE) {
          const span = bucketSpan(rEnd - rStart);
          const offset = Math.floor((childIdx - rStart) / span) * span;
          const bStart = rStart + offset;
          const bEnd = Math.min(rEnd, bStart + span);
          toExpand.push(`${curPath}#${bStart}:${bEnd - 1}`);
          rStart = bStart;
          rEnd = bEnd;
        }
      }
      if (isArr) {
        curPath = childJsonPath(curPath, seg.value, true);
        cur = cur[seg.value];
      } else {
        curPath = childJsonPath(curPath, seg.value, false);
        cur = cur[seg.value];
      }
      if (s < segs.length - 1 && cur !== null && typeof cur === "object") {
        toExpand.push(curPath);
      }
    }
    return toExpand;
  }

  // --- Markdown Block & Inline Parser helpers ---

  function slugifyHeading(text) {
    return String(text || "")
      .toLowerCase()
      .replace(/[^\w\s-]/g, "")
      .trim()
      .replace(/\s+/g, "-")
      .slice(0, 64) || "section";
  }

  function renderInlineMarkdown(text) {
    let s = escHtml(text);
    const slots = [];
    const stash = (html) => {
      const idx = slots.length;
      slots.push(html);
      return `\u0000M${idx}\u0000`;
    };
    s = s.replace(/`([^`]+)`/g, (_, code) => stash(`<code>${code}</code>`));
    s = s.replace(/!\[([^\]]*)\]\(([^)\s]+)\)/g, (_, alt, url) =>
      stash(`<img src="${safeUrl(url)}" alt="${alt}" loading="lazy" />`)
    );
    s = s.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_, label, url) =>
      stash(`<a href="${safeUrl(url)}" target="_blank" rel="noopener noreferrer">${label}</a>`)
    );
    s = s.replace(/~~([^~]+)~~/g, "<del>$1</del>");
    s = s.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
    s = s.replace(/(^|[^*])\*([^*\n]+)\*/g, "$1<em>$2</em>");
    s = s.replace(/\u0000M(\d+)\u0000/g, (_, i) => slots[Number(i)] || "");
    return s;
  }

  function highlightCode(code, lang) {
    const l = (lang || "").toLowerCase();
    const isHashComment = l === "py" || l === "python" || l === "sh" || l === "bash" || l === "yaml" || l === "yml" || l === "toml";
    const isSql = l === "sql";
    const isMarkup = l === "html" || l === "xml" || l === "svg";
    const isJson = l === "json" || l === "jsonl" || l === "ndjson";

    const kwSet = isJson
      ? new Set(["true", "false", "null"])
      : isSql
      ? new Set(["select", "from", "where", "insert", "into", "update", "delete", "create", "table", "join", "left", "right", "inner", "on", "group", "by", "order", "limit", "as", "and", "or", "not", "null", "true", "false", "distinct", "having", "values", "set"])
      : new Set(["const", "let", "var", "function", "return", "if", "else", "for", "while", "break", "continue", "class", "struct", "enum", "impl", "fn", "pub", "use", "mod", "match", "async", "await", "import", "export", "from", "def", "elif", "try", "catch", "except", "finally", "throw", "new", "true", "false", "null", "none", "self", "this", "in", "of", "type", "interface", "mut", "where", "loop", "true", "false", "echo", "export", "fi", "then", "do", "done"]);

    let out = "";
    const len = code.length;
    let i = 0;

    while (i < len) {
      const ch = code[i];
      const next = i + 1 < len ? code[i + 1] : "";

      // Comments
      if ((!isJson && !isMarkup && ch === "/" && next === "/") || (isHashComment && ch === "#") || (isSql && ch === "-" && next === "-")) {
        let end = code.indexOf("\n", i);
        if (end === -1) end = len;
        out += `<span class="__ec-com">${escHtml(code.slice(i, end))}</span>`;
        i = end;
        continue;
      }
      if (!isJson && !isMarkup && ch === "/" && next === "*") {
        let end = code.indexOf("*/", i + 2);
        end = end === -1 ? len : end + 2;
        out += `<span class="__ec-com">${escHtml(code.slice(i, end))}</span>`;
        i = end;
        continue;
      }
      if (isMarkup && ch === "<" && code.startsWith("<!--", i)) {
        let end = code.indexOf("-->", i + 4);
        end = end === -1 ? len : end + 3;
        out += `<span class="__ec-com">${escHtml(code.slice(i, end))}</span>`;
        i = end;
        continue;
      }
      // Strings
      if (ch === '"' || ch === "'" || (ch === "`" && !isSql && !isMarkup)) {
        const quote = ch;
        let j = i + 1;
        while (j < len) {
          if (code[j] === "\\" && j + 1 < len) {
            j += 2;
            continue;
          }
          if (code[j] === quote) {
            j++;
            break;
          }
          if (code[j] === "\n" && quote !== "`") break;
          j++;
        }
        out += `<span class="__ec-str">${escHtml(code.slice(i, j))}</span>`;
        i = j;
        continue;
      }
      // Numbers
      if (ch >= "0" && ch <= "9" && (i === 0 || !/[A-Za-z0-9_]/.test(code[i - 1]))) {
        let j = i + 1;
        while (j < len && /[0-9a-fA-FxXoObB._]/.test(code[j])) j++;
        out += `<span class="__ec-num">${escHtml(code.slice(i, j))}</span>`;
        i = j;
        continue;
      }
      // Markup tags
      if (isMarkup && ch === "<" && /[A-Za-z/!]/.test(next)) {
        let j = i + 1;
        while (j < len && code[j] !== ">" && code[j] !== " " && code[j] !== "\n") j++;
        out += `<span class="__ec-kw">${escHtml(code.slice(i, j))}</span>`;
        i = j;
        continue;
      }
      // Identifiers / keywords
      if (/[A-Za-z_]/.test(ch)) {
        let j = i + 1;
        while (j < len && /[A-Za-z0-9_]/.test(code[j])) j++;
        const word = code.slice(i, j);
        const check = isSql ? word.toLowerCase() : word;
        if (kwSet.has(check)) {
          out += `<span class="__ec-kw">${escHtml(word)}</span>`;
        } else {
          out += escHtml(word);
        }
        i = j;
        continue;
      }
      out += escHtml(ch);
      i++;
    }
    return out;
  }

  function parseMarkdownBlocks(md) {
    const lines = md.replace(/\r\n/g, "\n").split("\n");
    const blocks = [];
    const headings = [];
    const seenSlugs = new Map();
    let i = 0;

    while (i < lines.length) {
      const line = lines[i];
      const trimmedLine = line.trim();

      if (trimmedLine.startsWith("```") || trimmedLine.startsWith("~~~")) {
        const fence = trimmedLine.slice(0, 3);
        const lang = trimmedLine.slice(3).trim().split(/\s+/)[0] || "";
        const codeLines = [];
        i++;
        while (i < lines.length && !lines[i].trim().startsWith(fence)) {
          codeLines.push(lines[i]);
          i++;
        }
        i++;
        blocks.push({ kind: "code", lang, text: codeLines.join("\n") });
        continue;
      }

      if (/^\s*([-*_])\1{2,}\s*$/.test(line)) {
        blocks.push({ kind: "hr" });
        i++;
        continue;
      }

      const hMatch = line.match(/^(#{1,6})\s+(.*)$/);
      if (hMatch) {
        const level = hMatch[1].length;
        const text = hMatch[2].trim();
        const base = slugifyHeading(text);
        const n = (seenSlugs.get(base) || 0) + 1;
        seenSlugs.set(base, n);
        const id = n === 1 ? base : `${base}-${n}`;
        blocks.push({ kind: "heading", level, id, text });
        if (level <= 4) headings.push({ level, id, text });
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
        blocks.push({ kind: "table", headers, rows });
        continue;
      }

      if (/^>\s?/.test(line)) {
        const qLines = [];
        while (i < lines.length && /^>\s?/.test(lines[i])) {
          qLines.push(lines[i].replace(/^>\s?/, ""));
          i++;
        }
        blocks.push({ kind: "blockquote", lines: qLines });
        continue;
      }

      if (/^\s*[-*+]\s+/.test(line)) {
        const items = [];
        while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
          const itemRaw = lines[i].replace(/^\s*[-*+]\s+/, "");
          const task = itemRaw.match(/^\[( |x|X)\]\s+(.*)$/);
          if (task) {
            items.push({ task: true, checked: task[1].toLowerCase() === "x", text: task[2] });
          } else {
            items.push({ task: false, checked: false, text: itemRaw });
          }
          i++;
        }
        blocks.push({ kind: "ul", items });
        continue;
      }

      if (/^\s*\d+\.\s+/.test(line)) {
        const items = [];
        while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i])) {
          items.push(lines[i].replace(/^\s*\d+\.\s+/, ""));
          i++;
        }
        blocks.push({ kind: "ol", items });
        continue;
      }

      if (!trimmedLine) {
        i++;
        continue;
      }

      const pLines = [];
      while (
        i < lines.length &&
        lines[i].trim() &&
        !/^(#{1,6}\s+|```|~~~|>\s?|\s*[-*+]\s+|\s*\d+\.\s+|\|.+\|)/.test(lines[i])
      ) {
        pLines.push(lines[i]);
        i++;
      }
      blocks.push({ kind: "paragraph", lines: pLines });
    }
    return { blocks, headings };
  }

  function renderMarkdownBlockHtml(block) {
    switch (block.kind) {
      case "hr":
        return "<hr />";
      case "heading":
        return `<h${block.level} id="${escHtml(block.id)}">${renderInlineMarkdown(block.text)}</h${block.level}>`;
      case "code": {
        const langLbl = block.lang ? `<span class="__emd-code-lang">${escHtml(block.lang)}</span>` : "<span></span>";
        const rawCodeAttr = "";
        void rawCodeAttr;
        const highlighted = highlightCode(block.text, block.lang);
        return `<div class="__emd-code-wrap"><div class="__emd-code-head">${langLbl}<button class="__emd-code-copy" type="button">Copy</button></div><pre><code>${highlighted}</code></pre></div>`;
      }
      case "table": {
        let html = '<div class="__emd-table-scroll"><table><thead><tr>';
        for (const h of block.headers) html += `<th>${renderInlineMarkdown(h)}</th>`;
        html += "</tr></thead><tbody>";
        for (const r of block.rows) {
          html += "<tr>";
          for (const c of r) html += `<td>${renderInlineMarkdown(c)}</td>`;
          html += "</tr>";
        }
        html += "</tbody></table></div>";
        return html;
      }
      case "blockquote":
        return `<blockquote>${block.lines.map(renderInlineMarkdown).join("<br />")}</blockquote>`;
      case "ul":
        return `<ul>${block.items
          .map((it) =>
            it.task
              ? `<li class="__emd-task"><input type="checkbox" disabled ${it.checked ? "checked" : ""} /><span>${renderInlineMarkdown(it.text)}</span></li>`
              : `<li>${renderInlineMarkdown(it.text)}</li>`
          )
          .join("")}</ul>`;
      case "ol":
        return `<ol>${block.items.map((it) => `<li>${renderInlineMarkdown(it)}</li>`).join("")}</ol>`;
      case "paragraph":
        return `<p>${block.lines.map(renderInlineMarkdown).join("<br />")}</p>`;
      default:
        return "";
    }
  }

  // --- JWT & Base64 / Clipboard helpers ---

  function decodeBase64ToBytes(input) {
    let clean = String(input || "").trim().replace(/\s+/g, "");
    if (!clean) return null;
    clean = clean.replace(/-/g, "+").replace(/_/g, "/");
    if (/[^A-Za-z0-9+/=]/.test(clean)) return null;
    const rem = clean.length % 4;
    if (rem === 1) return null;
    if (rem === 2) clean += "==";
    else if (rem === 3) clean += "=";
    try {
      const bin = atob(clean);
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
      return bytes;
    } catch (_) {
      return null;
    }
  }

  function decodeBase64UrlToUtf8(input) {
    const bytes = decodeBase64ToBytes(input);
    if (!bytes) return null;
    try {
      return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    } catch (_) {
      return null;
    }
  }

  function formatRelDuration(diffSecs) {
    const abs = Math.abs(Math.round(diffSecs));
    if (abs < 60) return `${abs}s`;
    const mins = Math.floor(abs / 60);
    if (mins < 60) return `${mins}m`;
    const hours = Math.floor(mins / 60);
    if (hours < 48) return `${hours}h ${mins % 60}m`;
    const days = Math.floor(hours / 24);
    return `${days}d ${hours % 24}h`;
  }

  function tryParseJwt(text) {
    const trimmed = String(text || "").trim();
    if (trimmed.length < 16 || trimmed.length > 65536) return null;
    if (!/^[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]*$/.test(trimmed)) return null;
    const parts = trimmed.split(".");
    if (parts.length !== 3) return null;
    const hStr = decodeBase64UrlToUtf8(parts[0]);
    const pStr = decodeBase64UrlToUtf8(parts[1]);
    if (!hStr || !pStr) return null;
    let header;
    let payload;
    try {
      header = JSON.parse(hStr);
      payload = JSON.parse(pStr);
    } catch (_) {
      return null;
    }
    if (!header || typeof header !== "object" || Array.isArray(header)) return null;
    if (!payload || typeof payload !== "object" || Array.isArray(payload)) return null;
    const nowSec = Math.floor(Date.now() / 1000);
    let status = "no_exp";
    let statusText = "No expiration claim";
    if (typeof payload.nbf === "number" && payload.nbf > nowSec) {
      status = "not_yet_valid";
      statusText = `Valid in ${formatRelDuration(payload.nbf - nowSec)}`;
    } else if (typeof payload.exp === "number") {
      if (payload.exp < nowSec) {
        status = "expired";
        statusText = `Expired ${formatRelDuration(nowSec - payload.exp)} ago`;
      } else {
        status = "valid";
        statusText = `Expires in ${formatRelDuration(payload.exp - nowSec)}`;
      }
    }
    const sigBytes = parts[2] ? decodeBase64ToBytes(parts[2]) : new Uint8Array(0);
    return {
      header,
      payload,
      signature: parts[2],
      sigByteLen: sigBytes ? sigBytes.length : 0,
      alg: typeof header.alg === "string" ? header.alg : "none",
      status,
      statusText,
    };
  }

  function tryDecodeBase64Text(text) {
    let trimmed = String(text || "").trim();
    if (trimmed.length < 16 || trimmed.length > 5_000_000) return null;
    let mime = "";
    const dataPrefix = trimmed.match(/^data:([^;,]+)?(?:;charset=[^;,]+)?;base64,(.+)$/is);
    if (dataPrefix) {
      mime = dataPrefix[1] || "";
      trimmed = dataPrefix[2];
    }
    const compact = trimmed.replace(/\s+/g, "");
    if (compact.length < 16 || /[^A-Za-z0-9+/_=-]/.test(compact)) return null;
    const bytes = decodeBase64ToBytes(compact);
    if (!bytes || bytes.length < 8) return null;
    let decoded = "";
    try {
      decoded = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    } catch (_) {
      return null;
    }
    let printable = 0;
    const checkLen = Math.min(decoded.length, 4096);
    for (let i = 0; i < checkLen; i++) {
      const c = decoded.charCodeAt(i);
      if (c === 9 || c === 10 || c === 13 || (c >= 32 && c !== 127)) printable++;
    }
    if (checkLen === 0 || printable / checkLen < 0.85) return null;
    return { bytes, text: decoded, mime };
  }

  function detectClipboardMode(headText, fullText) {
    const trimmedHead = (headText || "").slice(0, 4096);
    const first = firstNonWsChar(trimmedHead);
    if (fullText.length <= 65536 && tryParseJwt(fullText)) return "jwt";
    if (first === "{" || first === "[") {
      try {
        JSON.parse(fullText);
        return "json";
      } catch (_) {}
      const jl = tryParseJsonLinesSync(trimmedHead, 3);
      if (jl && jl.length >= 2) return "jsonl";
    }
    // Check CSV/TSV with consistent multi-column rows
    const delim = detectCsvDelimiter(trimmedHead, "", "");
    const sampleIdx = indexCsvRowsSync(trimmedHead, delim);
    if (sampleIdx.count >= 2) {
      const c0 = countFieldsInLine(trimmedHead, sampleIdx.starts[0], sampleIdx.ends[0], delim.charCodeAt(0));
      const c1 = countFieldsInLine(trimmedHead, sampleIdx.starts[1], sampleIdx.ends[1], delim.charCodeAt(0));
      if (c0 >= 2 && c0 === c1) return "csv";
    }
    if (tryDecodeBase64Text(fullText)) return "base64";
    if (/(^|\n)#{1,6}\s+\S|(^|\n)```|(^|\n)\|.+\|\s*\n\|[\s:|-]+\||\[[^\]]+\]\(https?:\/\//.test(trimmedHead)) {
      return "markdown";
    }
    return "text";
  }

  // Conditional test export hook (no DOM required)
  if (typeof globalThis !== "undefined" && globalThis.__EDGEY_FMT_TEST__) {
    globalThis.__edgeyFormatInternals = {
      BUCKET_SIZE,
      detectMode,
      detectClipboardMode,
      detectCsvDelimiter,
      indexCsvRowsSync,
      parseCsvRow,
      tryParseJsonLinesSync,
      tryParseJwt,
      tryDecodeBase64Text,
      decodeBase64UrlToUtf8,
      childJsonPath,
      buildJsonRows,
      ancestorPathsForReveal,
      parseMarkdownBlocks,
      renderInlineMarkdown,
      renderMarkdownBlockHtml,
      highlightCode,
      safeUrl,
      escHtml,
    };
    return;
  }

  // --- Browser bootstrap ---

  if (window.__edgeyFormatted) return;
  const isClipboardViewer = window.__edgeyViewerClipboard === true;
  if (
    !isClipboardViewer &&
    location.protocol !== "http:" &&
    location.protocol !== "https:" &&
    location.protocol !== "file:"
  ) {
    return;
  }

  const body = document.body;
  if (!body) return;
  let pre = null;
  let extraChromeContainer = null;
  if (isClipboardViewer) {
    pre = document.getElementById("__edgey_clip") || body.querySelector("pre");
  } else if (body.children.length === 1 && body.firstElementChild && body.firstElementChild.tagName === "PRE") {
    pre = body.firstElementChild;
  } else if (body.children.length === 2) {
    const c0 = body.children[0];
    const c1 = body.children[1];
    if (c0.tagName === "PRE" && c1.classList.contains("json-formatter-container")) {
      pre = c0;
      extraChromeContainer = c1;
    } else if (c1.tagName === "PRE" && c0.classList.contains("json-formatter-container")) {
      pre = c1;
      extraChromeContainer = c0;
    }
  }
  if (!pre) return;

  let rawText = pre.textContent || "";
  if (!rawText.length || !firstNonWsChar(rawText)) return;

  const headSlice = rawText.length > 8192 ? rawText.slice(0, 8192) : rawText;
  let mode = isClipboardViewer
    ? detectClipboardMode(headSlice, rawText)
    : detectMode(document.contentType || "", location.pathname || "", headSlice);
  if (!mode) return;

  window.__edgeyFormatted = true;

  // Release Blink's giant raw <pre> layout tree immediately
  pre.textContent = "";
  pre.remove();
  if (extraChromeContainer) extraChromeContainer.remove();

  // --- Styles (Carbon Matte) ---
  const style = document.createElement("style");
  style.textContent = `
    * { box-sizing: border-box; }
    html, body {
      margin: 0 !important;
      padding: 0 !important;
      height: 100%;
      background: #0c0e13 !important;
      color: #e2e8f0 !important;
      font-family: "Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif !important;
      overflow: hidden;
    }
    .__edgey-fmt-wrap {
      display: flex;
      flex-direction: column;
      height: 100vh;
      width: 100vw;
      background: #0c0e13;
      color: #e2e8f0;
    }
    .__edgey-fmt-bar {
      flex: 0 0 auto;
      display: flex;
      align-items: center;
      flex-wrap: wrap;
      gap: 7px;
      padding: 8px 14px;
      background: rgba(20, 23, 32, 0.98);
      border-bottom: 1px solid rgba(255, 255, 255, 0.08);
      font-size: 12px;
      z-index: 20;
    }
    .__edgey-fmt-badge {
      padding: 2px 8px;
      border-radius: 999px;
      background: rgba(16, 185, 129, 0.14);
      border: 1px solid rgba(16, 185, 129, 0.35);
      color: #34d399;
      font-weight: 600;
      letter-spacing: 0.04em;
      font-size: 10.5px;
      user-select: none;
    }
    .__edgey-fmt-meta {
      color: #94a3b8;
      margin-right: auto;
      font-size: 11.5px;
      white-space: nowrap;
    }
    .__edgey-fmt-btn, .__edgey-fmt-select {
      background: #1a1f2b;
      color: #cbd5e1;
      border: 1px solid rgba(255, 255, 255, 0.11);
      border-radius: 6px;
      padding: 4px 9px;
      font-size: 11.5px;
      font-family: inherit;
      cursor: pointer;
      transition: background 110ms ease, color 110ms ease, border-color 110ms ease;
      white-space: nowrap;
    }
    .__edgey-fmt-btn:hover, .__edgey-fmt-select:hover {
      background: #252c3c;
      color: #f8fafc;
      border-color: rgba(255, 255, 255, 0.22);
    }
    .__edgey-fmt-btn.active {
      background: rgba(16, 185, 129, 0.16);
      color: #6ee7b7;
      border-color: rgba(16, 185, 129, 0.42);
    }
    .__edgey-fmt-search {
      background: #0f1218;
      color: #e2e8f0;
      border: 1px solid rgba(255, 255, 255, 0.12);
      border-radius: 6px;
      padding: 4px 9px;
      font-size: 11.5px;
      width: 210px;
      outline: none;
      font-family: inherit;
    }
    .__edgey-fmt-search:focus { border-color: rgba(16, 185, 129, 0.55); }
    .__edgey-fmt-subbar {
      flex: 0 0 auto;
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 4px 14px;
      background: #12151e;
      border-bottom: 1px solid rgba(255, 255, 255, 0.06);
      font-family: "Cascadia Code", Consolas, monospace;
      font-size: 11.5px;
      color: #94a3b8;
      min-height: 26px;
      overflow: hidden;
    }
    .__edgey-fmt-subbar-path {
      color: #93c5fd;
      cursor: pointer;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .__edgey-fmt-subbar-path:hover { text-decoration: underline; }
    .__edgey-fmt-stage {
      position: relative;
      flex: 1 1 auto;
      min-height: 0;
      overflow: hidden;
      display: flex;
      flex-direction: column;
    }
    .__edgey-vscroll {
      position: relative;
      flex: 1 1 auto;
      overflow: auto;
      contain: strict;
    }
    .__edgey-vspacer {
      position: relative;
      width: 100%;
    }
    .__edgey-vlayer {
      position: absolute;
      left: 0;
      top: 0;
      right: 0;
      will-change: transform;
    }
    .__edgey-progress {
      padding: 28px 24px;
      color: #94a3b8;
      font-size: 13px;
      display: flex;
      flex-direction: column;
      gap: 10px;
      max-width: 420px;
    }
    .__edgey-progress-track {
      height: 4px;
      border-radius: 999px;
      background: rgba(255,255,255,0.08);
      overflow: hidden;
    }
    .__edgey-progress-fill {
      height: 100%;
      width: 0%;
      background: #10b981;
      transition: width 80ms linear;
    }
    .__edgey-fmt-toast {
      position: fixed;
      bottom: 18px;
      right: 18px;
      z-index: 40;
      background: #161922;
      color: #34d399;
      border: 1px solid rgba(16, 185, 129, 0.42);
      border-radius: 8px;
      padding: 7px 13px;
      font-size: 12px;
      box-shadow: 0 10px 28px rgba(0, 0, 0, 0.5);
      opacity: 0;
      transform: translateY(6px);
      transition: opacity 150ms ease, transform 150ms ease;
      pointer-events: none;
    }
    .__edgey-fmt-toast.show { opacity: 1; transform: translateY(0); }

    /* Virtual JSON tree */
    .__ej-row {
      display: flex;
      align-items: center;
      height: ${ROW_HEIGHT}px;
      line-height: ${ROW_HEIGHT}px;
      padding-right: 16px;
      font-family: "Cascadia Code", "JetBrains Mono", Consolas, monospace;
      font-size: 12.5px;
      white-space: nowrap;
      overflow: hidden;
      border-radius: 3px;
    }
    .__ej-row:hover { background: rgba(255, 255, 255, 0.04); }
    .__ej-row.__ej-hl { background: rgba(16, 185, 129, 0.16); }
    .__ej-tog {
      display: inline-block;
      width: 16px;
      flex: 0 0 16px;
      text-align: center;
      color: #64748b;
      cursor: pointer;
      user-select: none;
      font-size: 10px;
    }
    .__ej-tog:hover { color: #f8fafc; }
    .__ej-key { color: #93c5fd; cursor: pointer; }
    .__ej-key:hover { text-decoration: underline; }
    .__ej-idx { color: #64748b; font-size: 11px; margin-right: 6px; user-select: none; }
    .__ej-str { color: #86efac; }
    .__ej-str a { color: #6ee7b7; text-decoration: underline; }
    .__ej-num { color: #fbbf24; }
    .__ej-bool { color: #c4b5fd; font-weight: 600; }
    .__ej-null { color: #94a3b8; font-style: italic; }
    .__ej-punct { color: #64748b; }
    .__ej-sum { color: #64748b; font-style: italic; font-size: 11.5px; cursor: pointer; }
    .__ej-bucket { color: #a5b4fc; font-style: italic; cursor: pointer; }
    .__ej-bucket:hover { text-decoration: underline; }
    .__ej-acts {
      margin-left: auto;
      display: none;
      gap: 4px;
      padding-left: 12px;
    }
    .__ej-row:hover .__ej-acts { display: flex; }
    .__ej-mini {
      background: #1c2230;
      color: #94a3b8;
      border: 1px solid rgba(255,255,255,0.1);
      border-radius: 4px;
      padding: 0 6px;
      height: 17px;
      line-height: 15px;
      font-size: 10px;
      font-family: "Segoe UI", system-ui, sans-serif;
      cursor: pointer;
    }
    .__ej-mini:hover { color: #f8fafc; border-color: rgba(255,255,255,0.28); }
    .__ej-hit-path { color: #93c5fd; margin-right: 10px; cursor: pointer; }
    .__ej-hit-val { color: #86efac; overflow: hidden; text-overflow: ellipsis; }

    /* Virtual CSV / JSON Table Grid */
    .__eg-wrap {
      display: flex;
      flex-direction: column;
      flex: 1 1 auto;
      min-height: 0;
    }
    .__eg-scroll {
      flex: 1 1 auto;
      overflow: auto;
      position: relative;
    }
    .__eg-head {
      position: sticky;
      top: 0;
      z-index: 10;
      display: flex;
      background: #151923;
      border-bottom: 1px solid rgba(255, 255, 255, 0.12);
      height: 30px;
      user-select: none;
    }
    .__eg-gutter-h, .__eg-gutter-c {
      flex: 0 0 64px;
      width: 64px;
      padding: 0 8px;
      text-align: right;
      color: #64748b;
      font-family: "Cascadia Code", Consolas, monospace;
      font-size: 11px;
      border-right: 1px solid rgba(255, 255, 255, 0.08);
      line-height: 28px;
      overflow: hidden;
      cursor: pointer;
      background: #12151e;
    }
    .__eg-gutter-c:hover { color: #34d399; }
    .__eg-th {
      position: relative;
      flex: 0 0 auto;
      display: flex;
      align-items: center;
      gap: 4px;
      padding: 0 8px;
      font-size: 11.5px;
      font-weight: 600;
      color: #e2e8f0;
      border-right: 1px solid rgba(255, 255, 255, 0.07);
      overflow: hidden;
      white-space: nowrap;
      cursor: pointer;
    }
    .__eg-th:hover { background: rgba(255, 255, 255, 0.05); }
    .__eg-th-name { overflow: hidden; text-overflow: ellipsis; }
    .__eg-th-type { color: #64748b; font-size: 10px; font-weight: 500; flex: 0 0 auto; }
    .__eg-th-sort { color: #34d399; font-size: 10px; margin-left: auto; flex: 0 0 auto; }
    .__eg-resizer {
      position: absolute;
      right: 0;
      top: 0;
      width: 5px;
      height: 100%;
      cursor: col-resize;
    }
    .__eg-resizer:hover { background: rgba(16, 185, 129, 0.6); }
    .__eg-body-spacer { position: relative; }
    .__eg-body-layer { position: absolute; left: 0; top: 0; will-change: transform; }
    .__eg-row {
      display: flex;
      height: ${GRID_ROW_HEIGHT}px;
      border-bottom: 1px solid rgba(255, 255, 255, 0.045);
    }
    .__eg-row:hover .__eg-td { background: rgba(255, 255, 255, 0.035); }
    .__eg-td {
      flex: 0 0 auto;
      padding: 0 8px;
      line-height: ${GRID_ROW_HEIGHT}px;
      font-family: "Cascadia Code", Consolas, monospace;
      font-size: 12px;
      color: #cbd5e1;
      border-right: 1px solid rgba(255, 255, 255, 0.045);
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      cursor: pointer;
    }
    .__eg-td.num { color: #fbbf24; text-align: right; }
    .__eg-td:hover { background: rgba(16, 185, 129, 0.12) !important; color: #f8fafc; }
    .__eg-detail {
      flex: 0 0 auto;
      padding: 6px 14px;
      background: #12151e;
      border-top: 1px solid rgba(255, 255, 255, 0.08);
      font-family: "Cascadia Code", Consolas, monospace;
      font-size: 11.5px;
      color: #cbd5e1;
      max-height: 76px;
      overflow: auto;
      white-space: pre-wrap;
      word-break: break-word;
    }

    /* Raw line viewer */
    .__eraw-pre {
      margin: 0;
      padding: 14px 18px 60px;
      height: 100%;
      overflow: auto;
      font-family: "Cascadia Code", Consolas, monospace;
      font-size: 12.5px;
      line-height: 1.5;
      color: #cbd5e1;
      white-space: pre-wrap;
      word-break: break-word;
    }
    .__eraw-row {
      display: flex;
      height: ${RAW_LINE_HEIGHT}px;
      line-height: ${RAW_LINE_HEIGHT}px;
      font-family: "Cascadia Code", Consolas, monospace;
      font-size: 12px;
      white-space: pre;
    }
    .__eraw-ln {
      flex: 0 0 68px;
      width: 68px;
      padding-right: 12px;
      text-align: right;
      color: #475569;
      user-select: none;
    }
    .__eraw-tx { color: #cbd5e1; }

    /* Markdown viewer */
    .__emd-shell {
      display: flex;
      flex: 1 1 auto;
      min-height: 0;
      overflow: hidden;
    }
    .__emd-toc {
      flex: 0 0 240px;
      width: 240px;
      overflow: auto;
      background: #11141c;
      border-right: 1px solid rgba(255, 255, 255, 0.07);
      padding: 12px 10px 40px;
      font-size: 12px;
    }
    .__emd-toc.hidden { display: none; }
    .__emd-toc-item {
      display: block;
      padding: 4px 8px;
      border-radius: 5px;
      color: #94a3b8;
      text-decoration: none;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
      cursor: pointer;
    }
    .__emd-toc-item:hover { background: rgba(255,255,255,0.06); color: #f8fafc; }
    .__emd-scroll {
      flex: 1 1 auto;
      overflow: auto;
      scroll-behavior: smooth;
    }
    .__emd-body {
      max-width: 860px;
      margin: 0 auto;
      padding: 26px 28px 80px;
      font-size: 15px;
      line-height: 1.68;
      color: #cbd5e1;
    }
    .__emd-chunk {
      content-visibility: auto;
      contain-intrinsic-size: auto 420px;
    }
    .__emd-chunk.__emd-dim { display: none; }
    .__emd-body h1, .__emd-body h2, .__emd-body h3, .__emd-body h4, .__emd-body h5, .__emd-body h6 {
      color: #f1f5f9;
      margin: 1.3em 0 0.55em;
      line-height: 1.3;
      font-weight: 600;
      scroll-margin-top: 16px;
    }
    .__emd-body h1 { font-size: 1.85em; border-bottom: 1px solid rgba(255,255,255,0.09); padding-bottom: 0.28em; }
    .__emd-body h2 { font-size: 1.4em; border-bottom: 1px solid rgba(255,255,255,0.07); padding-bottom: 0.2em; }
    .__emd-body h3 { font-size: 1.18em; }
    .__emd-body p { margin: 0.7em 0; }
    .__emd-body a { color: #34d399; text-decoration: none; border-bottom: 1px solid rgba(52,211,153,0.35); }
    .__emd-body a:hover { border-bottom-color: #34d399; }
    .__emd-body img { max-width: 100%; border-radius: 8px; }
    .__emd-body code {
      font-family: "Cascadia Code", Consolas, monospace;
      font-size: 0.88em;
      background: #161922;
      color: #e2e8f0;
      padding: 2px 5px;
      border-radius: 4px;
      border: 1px solid rgba(255,255,255,0.07);
    }
    .__emd-code-wrap {
      margin: 1em 0;
      border: 1px solid rgba(255,255,255,0.09);
      border-radius: 8px;
      overflow: hidden;
      background: #101217;
    }
    .__emd-code-head {
      display: flex;
      align-items: center;
      justify-content: space-between;
      padding: 5px 12px;
      background: #151923;
      border-bottom: 1px solid rgba(255,255,255,0.07);
      font-size: 11px;
      color: #94a3b8;
    }
    .__emd-code-lang { text-transform: uppercase; letter-spacing: 0.04em; font-weight: 600; }
    .__emd-code-copy {
      background: #1f2635;
      color: #cbd5e1;
      border: 1px solid rgba(255,255,255,0.1);
      border-radius: 5px;
      padding: 2px 8px;
      font-size: 10.5px;
      cursor: pointer;
    }
    .__emd-code-copy:hover { color: #fff; border-color: rgba(255,255,255,0.24); }
    .__emd-code-wrap pre {
      margin: 0;
      padding: 13px 15px;
      overflow-x: auto;
    }
    .__emd-code-wrap pre code {
      background: none;
      border: none;
      padding: 0;
      font-size: 13px;
      line-height: 1.5;
    }
    .__ec-kw { color: #c4b5fd; }
    .__ec-str { color: #86efac; }
    .__ec-num { color: #fbbf24; }
    .__ec-com { color: #64748b; font-style: italic; }
    .__emd-body blockquote {
      margin: 0.9em 0;
      padding: 6px 14px;
      border-left: 3px solid #10b981;
      background: rgba(16, 185, 129, 0.06);
      color: #94a3b8;
      border-radius: 0 6px 6px 0;
    }
    .__emd-body ul, .__emd-body ol { padding-left: 24px; margin: 0.6em 0; }
    .__emd-body li { margin: 0.25em 0; }
    .__emd-body li.__emd-task { list-style: none; margin-left: -18px; display: flex; gap: 7px; align-items: baseline; }
    .__emd-body hr { border: none; border-top: 1px solid rgba(255,255,255,0.1); margin: 1.5em 0; }
    .__emd-table-scroll { overflow-x: auto; margin: 1em 0; }
    .__emd-body table { width: 100%; border-collapse: collapse; font-size: 13.5px; }
    .__emd-body th, .__emd-body td { border: 1px solid rgba(255,255,255,0.1); padding: 7px 11px; text-align: left; }
    .__emd-body th { background: #161922; color: #f1f5f9; font-weight: 600; }

    /* JWT & Base64 Inspector */
    .__ejwt-scroll { flex: 1 1 auto; overflow: auto; padding: 20px 24px 64px; }
    .__ejwt-inner { max-width: 820px; margin: 0 auto; display: flex; flex-direction: column; gap: 14px; }
    .__ejwt-summary { display: flex; flex-wrap: wrap; gap: 8px; }
    .__ejwt-chip {
      padding: 4px 10px;
      border-radius: 6px;
      background: #141822;
      border: 1px solid rgba(255,255,255,0.09);
      font-size: 11.5px;
      color: #cbd5e1;
      font-family: "Cascadia Code", Consolas, monospace;
    }
    .__ejwt-chip b { color: #94a3b8; font-weight: 600; margin-right: 5px; font-family: "Segoe UI", system-ui, sans-serif; }
    .__ejwt-pill {
      padding: 2px 9px;
      border-radius: 999px;
      font-size: 11px;
      font-weight: 600;
    }
    .__ejwt-pill.valid { background: rgba(16,185,129,0.16); color: #6ee7b7; border: 1px solid rgba(16,185,129,0.42); }
    .__ejwt-pill.expired { background: rgba(244,63,94,0.16); color: #fda4af; border: 1px solid rgba(244,63,94,0.42); }
    .__ejwt-pill.warn { background: rgba(251,191,36,0.14); color: #fde047; border: 1px solid rgba(251,191,36,0.38); }
    .__ejwt-card {
      background: #11141c;
      border: 1px solid rgba(255,255,255,0.09);
      border-radius: 9px;
      overflow: hidden;
    }
    .__ejwt-card-head {
      display: flex;
      align-items: center;
      justify-content: space-between;
      padding: 8px 14px;
      background: #151923;
      border-bottom: 1px solid rgba(255,255,255,0.07);
      font-size: 11.5px;
      font-weight: 600;
      letter-spacing: 0.04em;
      color: #94a3b8;
    }
    .__ejwt-card-body {
      padding: 12px 14px;
      font-family: "Cascadia Code", Consolas, monospace;
      font-size: 12.5px;
      line-height: 1.65;
      white-space: pre-wrap;
      word-break: break-word;
    }
    .__ejwt-ts { color: #64748b; font-style: italic; font-size: 11.5px; margin-left: 8px; }
    .__eb64-banner {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 10px;
      padding: 9px 14px;
      background: rgba(16,185,129,0.10);
      border: 1px solid rgba(16,185,129,0.32);
      border-radius: 8px;
      font-size: 12px;
      color: #d1fae5;
    }
  `;
  (document.head || document.documentElement).appendChild(style);

  // --- Shared UI helpers ---

  function copyText(str) {
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(str).catch(() => fallbackCopy(str));
        return;
      }
    } catch (_) {}
    fallbackCopy(str);
  }

  function fallbackCopy(str) {
    const ta = document.createElement("textarea");
    ta.value = str;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    try { document.execCommand("copy"); } catch (_) {}
    ta.remove();
  }

  const wrap = document.createElement("div");
  wrap.className = "__edgey-fmt-wrap";
  const bar = document.createElement("div");
  bar.className = "__edgey-fmt-bar";
  const badge = document.createElement("span");
  badge.className = "__edgey-fmt-badge";
  const meta = document.createElement("span");
  meta.className = "__edgey-fmt-meta";
  meta.textContent = formatBytes(rawText.length);
  const stage = document.createElement("div");
  stage.className = "__edgey-fmt-stage";
  const toast = document.createElement("div");
  toast.className = "__edgey-fmt-toast";
  let toastTimer = null;

  function flashToast(msg) {
    toast.textContent = msg;
    toast.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toast.classList.remove("show"), 1800);
  }

  function mkBtn(label, onClick) {
    const b = document.createElement("button");
    b.type = "button";
    b.className = "__edgey-fmt-btn";
    b.textContent = label;
    if (onClick) b.addEventListener("click", onClick);
    return b;
  }

  function showProgress(label, frac) {
    let box = stage.querySelector(".__edgey-progress");
    if (!box) {
      stage.innerHTML = "";
      box = document.createElement("div");
      box.className = "__edgey-progress";
      box.innerHTML = `<div></div><div class="__edgey-progress-track"><div class="__edgey-progress-fill"></div></div>`;
      stage.appendChild(box);
    }
    box.firstChild.textContent = label;
    const pct = Math.max(0, Math.min(100, Math.round(frac * 100)));
    box.querySelector(".__edgey-progress-fill").style.width = `${pct}%`;
  }

  function createVirtualList(container, rowHeight, renderRangeFn) {
    const scroller = document.createElement("div");
    scroller.className = "__edgey-vscroll";
    const spacer = document.createElement("div");
    spacer.className = "__edgey-vspacer";
    const layer = document.createElement("div");
    layer.className = "__edgey-vlayer";
    spacer.appendChild(layer);
    scroller.appendChild(spacer);
    container.appendChild(scroller);

    let count = 0;
    let rafPending = false;
    let destroyed = false;

    function getMetrics() {
      const totalH = count * rowHeight;
      const scrollH = Math.min(totalH, MAX_SCROLL_H);
      const scale = scrollH > 0 ? totalH / scrollH : 1;
      return { totalH, scrollH, scale };
    }

    function renderNow() {
      if (destroyed) return;
      rafPending = false;
      const { totalH, scrollH, scale } = getMetrics();
      spacer.style.height = `${scrollH}px`;
      if (count === 0) {
        layer.innerHTML = "";
        layer.style.transform = "translateY(0px)";
        return;
      }
      const viewH = scroller.clientHeight || 600;
      const maxScrollTop = Math.max(0, scrollH - viewH);
      const st = Math.min(scroller.scrollTop, maxScrollTop);
      const virtualTop = st * scale;
      const start = Math.max(0, Math.floor(virtualTop / rowHeight) - 8);
      const visibleCount = Math.ceil(viewH / rowHeight) + 16;
      const end = Math.min(count, start + visibleCount);
      const offsetY = Math.max(0, Math.min(scrollH - (end - start) * rowHeight, st - (virtualTop - start * rowHeight)));
      layer.style.transform = `translateY(${Math.round(offsetY)}px)`;
      void totalH;
      renderRangeFn(layer, start, end);
    }

    scroller.addEventListener(
      "scroll",
      () => {
        if (!rafPending) {
          rafPending = true;
          requestAnimationFrame(renderNow);
        }
      },
      { passive: true }
    );

    const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(renderNow) : null;
    if (ro) ro.observe(scroller);

    return {
      scroller,
      layer,
      setCount(n) {
        count = n;
        renderNow();
      },
      scrollToIndex(idx) {
        const { scrollH, scale } = getMetrics();
        const target = (idx * rowHeight) / scale;
        scroller.scrollTop = Math.max(0, Math.min(scrollH, target - 80));
        renderNow();
      },
      renderNow,
      destroy() {
        destroyed = true;
        if (ro) ro.disconnect();
        scroller.remove();
      },
    };
  }

  // --- Virtualized Raw View ---

  let rawHost = null;
  let rawLinesIdx = null;
  let showingRaw = false;
  let activeFormattedHost = null;
  const toggleRawBtn = mkBtn("Raw", () => {
    showingRaw = !showingRaw;
    toggleRawBtn.textContent = showingRaw ? "Formatted" : "Raw";
    toggleRawBtn.classList.toggle("active", showingRaw);
    if (showingRaw) {
      if (activeFormattedHost) activeFormattedHost.style.display = "none";
      if (!rawHost) {
        rawHost = document.createElement("div");
        rawHost.style.display = "flex";
        rawHost.style.flexDirection = "column";
        rawHost.style.flex = "1 1 auto";
        rawHost.style.minHeight = "0";
        stage.appendChild(rawHost);
        mountRawView(rawHost);
      } else {
        rawHost.style.display = "flex";
      }
    } else {
      if (rawHost) rawHost.style.display = "none";
      if (activeFormattedHost) activeFormattedHost.style.display = "";
    }
  });

  function mountRawView(host) {
    if (rawText.length <= RAW_VIRTUAL_THRESHOLD) {
      const p = document.createElement("pre");
      p.className = "__eraw-pre";
      p.textContent = rawText;
      host.appendChild(p);
      return;
    }
    const build = () => {
      if (!rawLinesIdx) {
        rawLinesIdx = indexCsvRowsSync(rawText, "\n");
      }
      const vl = createVirtualList(host, RAW_LINE_HEIGHT, (layer, start, end) => {
        let html = "";
        for (let i = start; i < end; i++) {
          const s = rawLinesIdx.starts[i];
          const e = rawLinesIdx.ends[i];
          html += `<div class="__eraw-row"><span class="__eraw-ln">${i + 1}</span><span class="__eraw-tx">${escHtml(rawText.slice(s, e))}</span></div>`;
        }
        layer.innerHTML = html;
      });
      vl.setCount(rawLinesIdx.count);
    };
    if (rawText.length > 4_000_000 && !rawLinesIdx) {
      const state = {
        delimCode: 10,
        pos: 0,
        inQuotes: false,
        rowStart: 0,
        starts: new Int32Array(Math.min(262144, (rawText.length >> 6) + 64)),
        ends: new Int32Array(Math.min(262144, (rawText.length >> 6) + 64)),
        count: 0,
        done: false,
      };
      const step = () => {
        // Scan raw newlines without quote handling for raw view speed
        const len = rawText.length;
        const limit = Math.min(len, state.pos + 4_000_000);
        let i = state.pos;
        let rs = state.rowStart;
        let starts = state.starts;
        let ends = state.ends;
        let count = state.count;
        while (i < limit) {
          const nl = rawText.indexOf("\n", i);
          if (nl === -1 || nl >= limit) {
            i = limit;
            break;
          }
          const re = nl > rs && rawText.charCodeAt(nl - 1) === 13 ? nl - 1 : nl;
          if (count >= starts.length) {
            starts = growInt32(starts, count + 1);
            ends = growInt32(ends, count + 1);
          }
          starts[count] = rs;
          ends[count] = re;
          count++;
          rs = nl + 1;
          i = rs;
        }
        state.pos = i;
        state.rowStart = rs;
        state.starts = starts;
        state.ends = ends;
        state.count = count;
        if (i >= len) {
          if (rs < len) {
            if (count >= starts.length) {
              starts = growInt32(starts, count + 1);
              ends = growInt32(ends, count + 1);
            }
            starts[count] = rs;
            ends[count] = len;
            count++;
          }
          rawLinesIdx = {
            starts: starts.subarray(0, count),
            ends: ends.subarray(0, count),
            count,
          };
          host.innerHTML = "";
          build();
        } else {
          requestAnimationFrame(step);
        }
      };
      host.textContent = "Indexing raw lines…";
      requestAnimationFrame(() => {
        host.textContent = "";
        step();
      });
    } else {
      build();
    }
  }

  bar.appendChild(badge);
  bar.appendChild(meta);
  wrap.appendChild(bar);
  wrap.appendChild(stage);
  wrap.appendChild(toast);
  body.appendChild(wrap);

  // --- Shared Virtual Data Grid (used by CSV/TSV & JSON Table View) ---

  function mountVirtualGrid(host, opts) {
    // opts: { rowCount, getCell(rowIdx, colIdx), getRowValues(rowIdx), colNames, colWidths?, rawRowSlice?(rowIdx), onCopyCsv?, onCopyJson?, toolbarTarget? }
    const gridWrap = document.createElement("div");
    gridWrap.className = "__eg-wrap";
    const scroller = document.createElement("div");
    scroller.className = "__eg-scroll";
    const head = document.createElement("div");
    head.className = "__eg-head";
    const bodySpacer = document.createElement("div");
    bodySpacer.className = "__eg-body-spacer";
    const bodyLayer = document.createElement("div");
    bodyLayer.className = "__eg-body-layer";
    bodySpacer.appendChild(bodyLayer);
    scroller.appendChild(head);
    scroller.appendChild(bodySpacer);

    const detail = document.createElement("div");
    detail.className = "__eg-detail";
    detail.style.display = "none";

    gridWrap.appendChild(scroller);
    gridWrap.appendChild(detail);
    host.appendChild(gridWrap);

    let colNames = opts.colNames;
    let colCount = colNames.length;
    let colTypes = new Array(colCount).fill("text");
    let colWidths = new Array(colCount).fill(150);
    let viewIndices = new Int32Array(opts.rowCount);
    for (let i = 0; i < opts.rowCount; i++) viewIndices[i] = i;

    let sortCol = -1;
    let sortDir = 0; // 0 none, 1 asc, -1 desc
    let filterToken = 0;
    let rafPending = false;
    let destroyed = false;

    function inferColumns() {
      const sampleRows = Math.min(opts.rowCount, 50);
      for (let c = 0; c < colCount; c++) {
        let numHits = 0;
        let nonEmpty = 0;
        let maxLen = Math.max(String(colNames[c] || "").length + 4, 8);
        for (let r = 0; r < sampleRows; r++) {
          const val = opts.getCell(r, c);
          if (val === "" || val === null || val === undefined) continue;
          const s = String(val);
          nonEmpty++;
          if (s.length > maxLen) maxLen = s.length;
          if (!Number.isNaN(Number(s)) && s.trim() !== "") numHits++;
        }
        colTypes[c] = nonEmpty > 0 && numHits / nonEmpty >= 0.85 ? "num" : "text";
        colWidths[c] = Math.min(340, Math.max(92, maxLen * 8 + 26));
      }
    }
    inferColumns();

    function totalWidth() {
      let sum = 64;
      for (let c = 0; c < colCount; c++) sum += colWidths[c];
      return sum;
    }

    function renderHeader() {
      const tw = totalWidth();
      head.style.width = `${tw}px`;
      bodySpacer.style.width = `${tw}px`;
      let html = `<div class="__eg-gutter-h">#</div>`;
      for (let c = 0; c < colCount; c++) {
        const arrow = sortCol === c ? (sortDir === 1 ? "▲" : "▼") : "";
        const typeMark = colTypes[c] === "num" ? "#" : "Aa";
        html += `<div class="__eg-th" data-col="${c}" style="width:${colWidths[c]}px"><span class="__eg-th-name">${escHtml(colNames[c])}</span><span class="__eg-th-type">${typeMark}</span><span class="__eg-th-sort">${arrow}</span><span class="__eg-resizer" data-resize="${c}"></span></div>`;
      }
      head.innerHTML = html;
    }

    function getMetrics() {
      const totalH = viewIndices.length * GRID_ROW_HEIGHT;
      const scrollH = Math.min(totalH, MAX_SCROLL_H);
      const scale = scrollH > 0 ? totalH / scrollH : 1;
      return { totalH, scrollH, scale };
    }

    function renderRows() {
      if (destroyed) return;
      rafPending = false;
      const { scrollH, scale } = getMetrics();
      bodySpacer.style.height = `${scrollH}px`;
      const count = viewIndices.length;
      if (count === 0) {
        bodyLayer.innerHTML = `<div style="padding:20px 16px;color:#64748b;font-size:12.5px;">No matching rows.</div>`;
        bodyLayer.style.transform = "translateY(0px)";
        return;
      }
      const viewH = Math.max(200, (scroller.clientHeight || 600) - 30);
      const maxSt = Math.max(0, scrollH - viewH);
      const st = Math.min(scroller.scrollTop, maxSt);
      const virtualTop = st * scale;
      const start = Math.max(0, Math.floor(virtualTop / GRID_ROW_HEIGHT) - 6);
      const vis = Math.ceil(viewH / GRID_ROW_HEIGHT) + 12;
      const end = Math.min(count, start + vis);
      const offsetY = Math.max(0, Math.min(scrollH - (end - start) * GRID_ROW_HEIGHT, st - (virtualTop - start * GRID_ROW_HEIGHT)));
      bodyLayer.style.transform = `translateY(${Math.round(offsetY)}px)`;

      let html = "";
      for (let i = start; i < end; i++) {
        const rawIdx = viewIndices[i];
        const vals = opts.getRowValues(rawIdx);
        html += `<div class="__eg-row" data-r="${rawIdx}">`;
        html += `<div class="__eg-gutter-c" data-act="row" title="Click to copy row as JSON">${rawIdx + 1}</div>`;
        for (let c = 0; c < colCount; c++) {
          const v = c < vals.length && vals[c] != null ? String(vals[c]) : "";
          const cls = colTypes[c] === "num" ? "__eg-td num" : "__eg-td";
          html += `<div class="${cls}" data-c="${c}" style="width:${colWidths[c]}px">${escHtml(v)}</div>`;
        }
        html += `</div>`;
      }
      bodyLayer.innerHTML = html;
    }

    scroller.addEventListener(
      "scroll",
      () => {
        if (!rafPending) {
          rafPending = true;
          requestAnimationFrame(renderRows);
        }
      },
      { passive: true }
    );

    const ro = typeof ResizeObserver !== "undefined" ? new ResizeObserver(renderRows) : null;
    if (ro) ro.observe(scroller);

    // Header sort & resize
    head.addEventListener("mousedown", (e) => {
      const rz = e.target.closest(".__eg-resizer");
      if (!rz) return;
      e.preventDefault();
      e.stopPropagation();
      const col = Number(rz.dataset.resize);
      const startX = e.clientX;
      const startW = colWidths[col];
      const onMove = (me) => {
        colWidths[col] = Math.max(60, Math.min(600, startW + (me.clientX - startX)));
        renderHeader();
        renderRows();
      };
      const onUp = () => {
        window.removeEventListener("mousemove", onMove);
        window.removeEventListener("mouseup", onUp);
      };
      window.addEventListener("mousemove", onMove);
      window.addEventListener("mouseup", onUp);
    });

    head.addEventListener("click", (e) => {
      if (e.target.closest(".__eg-resizer")) return;
      const th = e.target.closest(".__eg-th");
      if (!th) return;
      const col = Number(th.dataset.col);
      if (sortCol === col) {
        sortDir = sortDir === 1 ? -1 : sortDir === -1 ? 0 : 1;
        if (sortDir === 0) sortCol = -1;
      } else {
        sortCol = col;
        sortDir = 1;
      }
      applySort();
    });

    function applySort() {
      if (sortCol < 0 || sortDir === 0) {
        // Restore ascending raw row order
        const sorted = Array.from(viewIndices);
        sorted.sort((a, b) => a - b);
        viewIndices = Int32Array.from(sorted);
        renderHeader();
        renderRows();
        return;
      }
      const col = sortCol;
      const dir = sortDir;
      const n = viewIndices.length;
      const isNum = colTypes[col] === "num";
      const order = new Int32Array(n);
      for (let i = 0; i < n; i++) order[i] = i;

      if (isNum) {
        const keys = new Float64Array(n);
        for (let i = 0; i < n; i++) {
          const s = opts.getCell(viewIndices[i], col);
          const v = s === "" || s == null ? Number.NaN : Number(s);
          keys[i] = v;
        }
        order.sort((a, b) => {
          const va = keys[a];
          const vb = keys[b];
          const na = Number.isNaN(va);
          const nb = Number.isNaN(vb);
          if (na && nb) return 0;
          if (na) return 1;
          if (nb) return -1;
          return (va - vb) * dir;
        });
      } else {
        const keys = new Array(n);
        for (let i = 0; i < n; i++) {
          const s = opts.getCell(viewIndices[i], col);
          keys[i] = s == null ? "" : String(s).toLowerCase();
        }
        order.sort((a, b) => {
          const ka = keys[a];
          const kb = keys[b];
          if (ka < kb) return -1 * dir;
          if (ka > kb) return 1 * dir;
          return 0;
        });
      }
      const next = new Int32Array(n);
      for (let i = 0; i < n; i++) next[i] = viewIndices[order[i]];
      viewIndices = next;
      renderHeader();
      renderRows();
      flashToast(`Sorted by ${colNames[col]} (${dir === 1 ? "asc" : "desc"})`);
    }

    function applyFilter(query, onCount) {
      const token = ++filterToken;
      const q = (query || "").trim();
      if (!q) {
        const full = new Int32Array(opts.rowCount);
        for (let i = 0; i < opts.rowCount; i++) full[i] = i;
        viewIndices = full;
        if (sortCol >= 0 && sortDir !== 0) {
          applySort();
        } else {
          renderRows();
        }
        if (onCount) onCount(viewIndices.length, opts.rowCount);
        return;
      }

      let targetCol = -1;
      let needle = q.toLowerCase();
      const colon = q.indexOf(":");
      if (colon > 0) {
        const colCand = q.slice(0, colon).trim().toLowerCase();
        const found = colNames.findIndex((nm) => String(nm).toLowerCase() === colCand);
        if (found >= 0) {
          targetCol = found;
          needle = q.slice(colon + 1).trim().toLowerCase();
        }
      }

      let matches = new Int32Array(1024);
      let mCount = 0;
      let r = 0;
      const total = opts.rowCount;

      const chunk = () => {
        if (token !== filterToken || destroyed) return;
        const t0 = performance.now();
        while (r < total) {
          let hit = false;
          if (targetCol >= 0) {
            const v = opts.getCell(r, targetCol);
            hit = v != null && String(v).toLowerCase().includes(needle);
          } else if (opts.rawRowSlice) {
            hit = opts.rawRowSlice(r).toLowerCase().includes(needle);
          } else {
            const vals = opts.getRowValues(r);
            for (let c = 0; c < vals.length; c++) {
              if (vals[c] != null && String(vals[c]).toLowerCase().includes(needle)) {
                hit = true;
                break;
              }
            }
          }
          if (hit) {
            if (mCount >= matches.length) matches = growInt32(matches, mCount + 1);
            matches[mCount++] = r;
          }
          r++;
          if ((r & 1023) === 0 && performance.now() - t0 > 10) break;
        }
        if (r < total) {
          if (onCount) onCount(mCount, total, true);
          requestAnimationFrame(chunk);
        } else {
          viewIndices = matches.subarray(0, mCount);
          if (sortCol >= 0 && sortDir !== 0) {
            applySort();
          } else {
            scroller.scrollTop = 0;
            renderRows();
          }
          if (onCount) onCount(mCount, total, false);
        }
      };
      requestAnimationFrame(chunk);
    }

    // Delegated cell & row click
    bodyLayer.addEventListener("click", (e) => {
      const rowEl = e.target.closest(".__eg-row");
      if (!rowEl) return;
      const rIdx = Number(rowEl.dataset.r);
      if (e.target.closest(".__eg-gutter-c")) {
        const vals = opts.getRowValues(rIdx);
        const obj = {};
        for (let c = 0; c < colCount; c++) obj[colNames[c]] = vals[c] != null ? vals[c] : "";
        copyText(JSON.stringify(obj, null, 2));
        flashToast(`Copied row ${rIdx + 1} as JSON`);
        return;
      }
      const td = e.target.closest(".__eg-td");
      if (td) {
        const cIdx = Number(td.dataset.c);
        const v = opts.getCell(rIdx, cIdx);
        const str = v == null ? "" : String(v);
        copyText(str);
        detail.style.display = "block";
        detail.textContent = `Row ${rIdx + 1} · ${colNames[cIdx]}: ${str}`;
        flashToast("Copied cell value");
      }
    });

    renderHeader();
    renderRows();

    return {
      getViewIndices: () => viewIndices,
      applyFilter,
      updateData(newOpts) {
        opts = { ...opts, ...newOpts };
        colNames = opts.colNames;
        colCount = colNames.length;
        colTypes = new Array(colCount).fill("text");
        colWidths = new Array(colCount).fill(150);
        sortCol = -1;
        sortDir = 0;
        viewIndices = new Int32Array(opts.rowCount);
        for (let i = 0; i < opts.rowCount; i++) viewIndices[i] = i;
        inferColumns();
        renderHeader();
        renderRows();
      },
      destroy() {
        destroyed = true;
        filterToken++;
        if (ro) ro.disconnect();
        gridWrap.remove();
      },
    };
  }

  // --- Mode 1: JSON / JSONL ---

  function startJsonMode(initialMode) {
    badge.textContent = initialMode === "jsonl" ? "JSONL" : "JSON";

    const parseJsonAsync = (onParsed) => {
      try {
        const obj = JSON.parse(rawText);
        onParsed(obj, false);
        return;
      } catch (_) {}

      // Fallback: JSONL / NDJSON
      const isHintedJsonl = initialMode === "jsonl";
      const preview = tryParseJsonLinesSync(rawText.slice(0, 65536), 5);
      if (!preview && !isHintedJsonl) {
        // Not valid JSON or JSONL -> fall back to plain raw view cleanly
        wrap.remove();
        const plain = document.createElement("pre");
        plain.className = "__eraw-pre";
        plain.textContent = rawText;
        body.appendChild(plain);
        return;
      }
      if (rawText.length <= LARGE_FILE_BYTES) {
        const arr = tryParseJsonLinesSync(rawText);
        if (arr) {
          badge.textContent = "JSONL";
          onParsed(arr, true);
          return;
        }
      } else {
        // Time-sliced JSONL parser
        const out = [];
        const len = rawText.length;
        let i = 0;
        const step = () => {
          const t0 = performance.now();
          while (i < len) {
            let end = rawText.indexOf("\n", i);
            if (end === -1) end = len;
            let le = end;
            if (le > i && rawText.charCodeAt(le - 1) === 13) le--;
            let ls = i;
            while (ls < le && (rawText.charCodeAt(ls) === 32 || rawText.charCodeAt(ls) === 9)) ls++;
            if (ls < le) {
              try {
                out.push(JSON.parse(rawText.slice(ls, le)));
              } catch (_) {
                out.push({ __parseError: rawText.slice(ls, Math.min(le, ls + 200)) });
              }
            }
            i = end + 1;
            if ((out.length & 511) === 0 && performance.now() - t0 > 12) break;
          }
          if (i < len) {
            showProgress(`Parsing JSONL (${formatNum(out.length)} records)…`, i / len);
            requestAnimationFrame(step);
          } else {
            badge.textContent = "JSONL";
            onParsed(out, true);
          }
        };
        showProgress("Parsing JSONL…", 0);
        requestAnimationFrame(step);
        return;
      }
      wrap.remove();
      const plain = document.createElement("pre");
      plain.className = "__eraw-pre";
      plain.textContent = rawText;
      body.appendChild(plain);
    };

    const mountJsonUi = (rootVal, isJsonl) => {
      stage.innerHTML = "";
      const isObjArray =
        Array.isArray(rootVal) &&
        rootVal.length > 0 &&
        rootVal[0] !== null &&
        typeof rootVal[0] === "object" &&
        !Array.isArray(rootVal[0]);

      if (Array.isArray(rootVal)) {
        meta.textContent = `${formatBytes(rawText.length)} · ${formatNum(rootVal.length)} ${isJsonl ? "records" : "items"}`;
      } else if (rootVal && typeof rootVal === "object") {
        meta.textContent = `${formatBytes(rawText.length)} · ${formatNum(Object.keys(rootVal).length)} keys`;
      }

      const jsonHost = document.createElement("div");
      jsonHost.style.display = "flex";
      jsonHost.style.flexDirection = "column";
      jsonHost.style.flex = "1 1 auto";
      jsonHost.style.minHeight = "0";
      stage.appendChild(jsonHost);
      activeFormattedHost = jsonHost;

      // Sticky JSON path breadcrumb subbar
      const subbar = document.createElement("div");
      subbar.className = "__edgey-fmt-subbar";
      const subLbl = document.createElement("span");
      subLbl.textContent = "Path:";
      const subPath = document.createElement("span");
      subPath.className = "__edgey-fmt-subbar-path";
      subPath.textContent = "$";
      subPath.addEventListener("click", () => {
        copyText(subPath.textContent);
        flashToast(`Copied ${subPath.textContent}`);
      });
      const matchBadge = document.createElement("span");
      matchBadge.style.marginLeft = "auto";
      matchBadge.style.color = "#6ee7b7";
      subbar.appendChild(subLbl);
      subbar.appendChild(subPath);
      subbar.appendChild(matchBadge);
      jsonHost.appendChild(subbar);

      const treeHost = document.createElement("div");
      treeHost.style.display = "flex";
      treeHost.style.flexDirection = "column";
      treeHost.style.flex = "1 1 auto";
      treeHost.style.minHeight = "0";
      jsonHost.appendChild(treeHost);

      const expanded = new Set(["$"]);
      if (rawText.length <= 128 * 1024) {
        if (rootVal && typeof rootVal === "object") {
          if (Array.isArray(rootVal) && rootVal.length <= 40) {
            for (let i = 0; i < rootVal.length; i++) {
              if (rootVal[i] && typeof rootVal[i] === "object") expanded.add(childJsonPath("$", i, true));
            }
          } else if (!Array.isArray(rootVal)) {
            const ks = Object.keys(rootVal);
            if (ks.length <= 40) {
              for (const k of ks) {
                if (rootVal[k] && typeof rootVal[k] === "object") expanded.add(childJsonPath("$", k, false));
              }
            }
          }
        }
      }

      let rows = [];
      let searchHits = null;
      let highlightPath = null;
      let searchGen = 0;
      let tableMode = false;
      let tableHost = null;
      let gridCtrl = null;

      function rebuildRows() {
        const res = buildJsonRows(rootVal, expanded, { maxRows: MAX_EXPAND_ROWS });
        rows = res.rows;
        if (res.truncated) {
          flashToast(`Showing first ${formatNum(MAX_EXPAND_ROWS)} visible rows`);
        }
        if (!searchHits) {
          vl.setCount(rows.length);
        }
      }

      function renderPrimValue(val) {
        if (val === null) return `<span class="__ej-null">null</span>`;
        if (typeof val === "string") {
          const disp = val.length > 500 ? `${val.slice(0, 500)}…` : val;
          if (/^https?:\/\/\S+$/i.test(val)) {
            return `<span class="__ej-str">"<a href="${safeUrl(val)}" target="_blank" rel="noopener noreferrer">${escHtml(disp)}</a>"</span>`;
          }
          return `<span class="__ej-str">${escHtml(JSON.stringify(disp))}</span>`;
        }
        if (typeof val === "number") return `<span class="__ej-num">${String(val)}</span>`;
        return `<span class="__ej-bool">${String(val)}</span>`;
      }

      const vl = createVirtualList(treeHost, ROW_HEIGHT, (layer, start, end) => {
        let html = "";
        if (searchHits) {
          for (let i = start; i < end; i++) {
            const hit = searchHits[i];
            html += `<div class="__ej-row" data-hit="${i}" style="padding-left:14px">`;
            html += `<span class="__ej-hit-path" data-act="reveal">${escHtml(hit.path)}</span>`;
            html += `<span class="__ej-hit-val">${escHtml(hit.preview)}</span>`;
            html += `<span class="__ej-acts"><button type="button" class="__ej-mini" data-act="reveal">Reveal</button><button type="button" class="__ej-mini" data-act="cpath">Path</button><button type="button" class="__ej-mini" data-act="cval">Value</button></span>`;
            html += `</div>`;
          }
          layer.innerHTML = html;
          return;
        }
        for (let i = start; i < end; i++) {
          const r = rows[i];
          const pad = 12 + r.depth * 18;
          const hlCls = highlightPath && r.path === highlightPath ? " __ej-hl" : "";
          html += `<div class="__ej-row${hlCls}" data-idx="${i}" style="padding-left:${pad}px">`;
          if (r.kind === "bucket") {
            html += `<span class="__ej-tog" data-act="tog">${r.expanded ? "▼" : "▶"}</span>`;
            html += `<span class="__ej-bucket" data-act="tog">${escHtml(r.label)}</span>`;
            html += `<span class="__ej-sum" data-act="tog">&nbsp;(${formatNum(r.count)} items)</span>`;
          } else if (r.kind === "open") {
            if (r.count > 0) {
              html += `<span class="__ej-tog" data-act="tog">${r.expanded ? "▼" : "▶"}</span>`;
            } else {
              html += `<span class="__ej-tog"></span>`;
            }
            if (r.key !== null) {
              html += `<span class="__ej-key" data-act="cpath" title="Copy path: ${escHtml(r.path)}">${escHtml(JSON.stringify(r.key))}</span><span class="__ej-punct">: </span>`;
            } else if (r.arrayIdx !== null) {
              html += `<span class="__ej-idx">${r.arrayIdx}</span>`;
            }
            const op = r.isArr ? "[" : "{";
            const cl = r.isArr ? "]" : "}";
            if (r.count === 0) {
              html += `<span class="__ej-punct">${op}${cl}${r.comma}</span>`;
            } else if (r.expanded) {
              html += `<span class="__ej-punct">${op}</span>`;
            } else {
              html += `<span class="__ej-punct">${op}</span><span class="__ej-sum" data-act="tog"> ${formatNum(r.count)} ${r.isArr ? "items" : "keys"} ${cl}${r.comma}</span>`;
            }
            html += `<span class="__ej-acts"><button type="button" class="__ej-mini" data-act="cpath">Path</button><button type="button" class="__ej-mini" data-act="cval">Value</button></span>`;
          } else if (r.kind === "close") {
            html += `<span class="__ej-tog"></span><span class="__ej-punct">${r.isArr ? "]" : "}"}${r.comma}</span>`;
          } else {
            html += `<span class="__ej-tog"></span>`;
            if (r.key !== null) {
              html += `<span class="__ej-key" data-act="cpath" title="Copy path: ${escHtml(r.path)}">${escHtml(JSON.stringify(r.key))}</span><span class="__ej-punct">: </span>`;
            } else if (r.arrayIdx !== null) {
              html += `<span class="__ej-idx">${r.arrayIdx}</span>`;
            }
            html += renderPrimValue(r.value);
            if (r.comma) html += `<span class="__ej-punct">${r.comma}</span>`;
            html += `<span class="__ej-acts"><button type="button" class="__ej-mini" data-act="cpath">Path</button><button type="button" class="__ej-mini" data-act="cval">Value</button></span>`;
          }
          html += `</div>`;
        }
        layer.innerHTML = html;
      });

      function copyValueSafe(val) {
        if (val === null || typeof val !== "object") {
          copyText(String(val));
          flashToast("Copied value");
          return;
        }
        try {
          const s = JSON.stringify(val, null, 2);
          copyText(s);
          flashToast(`Copied JSON (${formatBytes(s.length)})`);
        } catch (_) {
          flashToast("Value too large to copy");
        }
      }

      vl.layer.addEventListener("mousemove", (e) => {
        const rowEl = e.target.closest(".__ej-row");
        if (!rowEl) return;
        if (searchHits && rowEl.dataset.hit != null) {
          const hit = searchHits[Number(rowEl.dataset.hit)];
          if (hit) subPath.textContent = hit.path;
        } else if (rowEl.dataset.idx != null) {
          const r = rows[Number(rowEl.dataset.idx)];
          if (r && r.path) subPath.textContent = r.path;
        }
      });

      vl.layer.addEventListener("click", (e) => {
        const actEl = e.target.closest("[data-act]");
        const rowEl = e.target.closest(".__ej-row");
        if (!rowEl || !actEl) return;
        const act = actEl.dataset.act;

        if (searchHits && rowEl.dataset.hit != null) {
          const hit = searchHits[Number(rowEl.dataset.hit)];
          if (!hit) return;
          if (act === "cpath") {
            copyText(hit.path);
            flashToast(`Copied ${hit.path}`);
          } else if (act === "cval") {
            copyValueSafe(hit.value);
          } else if (act === "reveal") {
            const anc = ancestorPathsForReveal(rootVal, hit.path);
            for (const p of anc) expanded.add(p);
            search.value = "";
            searchHits = null;
            matchBadge.textContent = "";
            highlightPath = hit.path;
            rebuildRows();
            const targetIdx = rows.findIndex((r) => r.path === hit.path && r.kind !== "close");
            if (targetIdx >= 0) vl.scrollToIndex(targetIdx);
            setTimeout(() => {
              highlightPath = null;
              vl.renderNow();
            }, 1800);
          }
          return;
        }

        if (rowEl.dataset.idx == null) return;
        const r = rows[Number(rowEl.dataset.idx)];
        if (!r) return;
        if (act === "tog") {
          if (expanded.has(r.id)) expanded.delete(r.id);
          else expanded.add(r.id);
          rebuildRows();
        } else if (act === "cpath") {
          copyText(r.path);
          flashToast(`Copied ${r.path}`);
        } else if (act === "cval") {
          copyValueSafe(r.value);
        }
      });

      // Toolbar controls
      const search = document.createElement("input");
      search.type = "search";
      search.className = "__edgey-fmt-search";
      search.placeholder = "Filter keys or values…";

      let filterTimer = null;
      search.addEventListener("input", () => {
        clearTimeout(filterTimer);
        filterTimer = setTimeout(() => {
          const q = search.value.trim().toLowerCase();
          if (tableMode && gridCtrl) {
            gridCtrl.applyFilter(q, (m, tot, busy) => {
              matchBadge.textContent = q
                ? `${formatNum(m)} / ${formatNum(tot)} rows${busy ? "…" : ""}`
                : "";
            });
            return;
          }
          const gen = ++searchGen;
          if (!q) {
            searchHits = null;
            matchBadge.textContent = "";
            vl.setCount(rows.length);
            return;
          }
          const hits = [];
          const stack = [{ val: rootVal, path: "$", key: null }];
          const MAX_HITS = 50_000;
          const step = () => {
            if (gen !== searchGen) return;
            const t0 = performance.now();
            while (stack.length > 0 && hits.length < MAX_HITS) {
              const cur = stack.pop();
              const kMatch = cur.key !== null && String(cur.key).toLowerCase().includes(q);
              if (cur.val === null || typeof cur.val !== "object") {
                const vs = String(cur.val);
                if (kMatch || vs.toLowerCase().includes(q)) {
                  hits.push({ path: cur.path, value: cur.val, preview: vs.slice(0, 180) });
                }
              } else {
                if (kMatch) {
                  hits.push({
                    path: cur.path,
                    value: cur.val,
                    preview: Array.isArray(cur.val) ? `[${cur.val.length} items]` : `{${Object.keys(cur.val).length} keys}`,
                  });
                }
                if (Array.isArray(cur.val)) {
                  for (let i = cur.val.length - 1; i >= 0; i--) {
                    stack.push({ val: cur.val[i], path: childJsonPath(cur.path, i, true), key: null });
                  }
                } else {
                  const ks = Object.keys(cur.val);
                  for (let i = ks.length - 1; i >= 0; i--) {
                    const k = ks[i];
                    stack.push({ val: cur.val[k], path: childJsonPath(cur.path, k, false), key: k });
                  }
                }
              }
              if ((hits.length & 127) === 0 && performance.now() - t0 > 10) break;
            }
            searchHits = hits;
            matchBadge.textContent = `${formatNum(hits.length)}${hits.length >= MAX_HITS ? "+" : ""} matches${stack.length > 0 && hits.length < MAX_HITS ? "…" : ""}`;
            vl.setCount(hits.length);
            if (stack.length > 0 && hits.length < MAX_HITS) {
              requestAnimationFrame(step);
            }
          };
          requestAnimationFrame(step);
        }, 120);
      });

      const expandBtn = mkBtn("Expand +1", () => {
        if (tableMode) return;
        let added = 0;
        for (const r of rows) {
          if ((r.kind === "open" || r.kind === "bucket") && r.count > 0 && !expanded.has(r.id)) {
            expanded.add(r.id);
            added++;
            if (rows.length + added >= MAX_EXPAND_ROWS) break;
          }
        }
        rebuildRows();
        if (added === 0) flashToast("All visible nodes expanded");
      });

      const collapseBtn = mkBtn("Collapse All", () => {
        if (tableMode) return;
        expanded.clear();
        expanded.add("$");
        rebuildRows();
        vl.scrollToIndex(0);
      });

      let tableBtn = null;
      if (isObjArray) {
        tableBtn = mkBtn("Table", () => {
          tableMode = !tableMode;
          tableBtn.classList.toggle("active", tableMode);
          tableBtn.textContent = tableMode ? "Tree" : "Table";
          expandBtn.style.display = tableMode ? "none" : "";
          collapseBtn.style.display = tableMode ? "none" : "";
          subbar.style.display = tableMode ? "none" : "flex";
          treeHost.style.display = tableMode ? "none" : "flex";
          if (tableMode) {
            if (!tableHost) {
              tableHost = document.createElement("div");
              tableHost.style.display = "flex";
              tableHost.style.flexDirection = "column";
              tableHost.style.flex = "1 1 auto";
              tableHost.style.minHeight = "0";
              jsonHost.appendChild(tableHost);

              const colSet = new Set();
              const sampleN = Math.min(rootVal.length, 200);
              for (let i = 0; i < sampleN; i++) {
                const item = rootVal[i];
                if (item && typeof item === "object" && !Array.isArray(item)) {
                  for (const k of Object.keys(item)) {
                    if (colSet.size < 200) colSet.add(k);
                  }
                }
              }
              const cols = Array.from(colSet);
              const fmtCell = (v) => {
                if (v == null) return "";
                if (typeof v === "object") return JSON.stringify(v);
                return String(v);
              };
              gridCtrl = mountVirtualGrid(tableHost, {
                rowCount: rootVal.length,
                colNames: cols,
                getCell(rIdx, cIdx) {
                  const row = rootVal[rIdx];
                  if (!row || typeof row !== "object") return "";
                  return fmtCell(row[cols[cIdx]]);
                },
                getRowValues(rIdx) {
                  const row = rootVal[rIdx];
                  if (!row || typeof row !== "object") return [];
                  return cols.map((k) => fmtCell(row[k]));
                },
              });
            } else {
              tableHost.style.display = "flex";
            }
          } else if (tableHost) {
            tableHost.style.display = "none";
          }
        });
      }

      const copyBtn = mkBtn("Copy JSON", () => {
        if (rawText.length <= MAX_PRETTY_COPY_BYTES) {
          copyText(JSON.stringify(rootVal, null, 2));
          flashToast("Copied formatted JSON");
        } else {
          copyText(rawText);
          flashToast("Copied raw JSON (file > 10 MB)");
        }
      });

      bar.appendChild(search);
      if (tableBtn) bar.appendChild(tableBtn);
      bar.appendChild(expandBtn);
      bar.appendChild(collapseBtn);
      bar.appendChild(copyBtn);
      bar.appendChild(toggleRawBtn);

      rebuildRows();
    };

    parseJsonAsync(mountJsonUi);
  }

  // --- Mode 2: CSV / TSV ---

  function startCsvMode() {
    let delim = detectCsvDelimiter(rawText, location.pathname || "", document.contentType || "");
    let hasHeader = true;
    badge.textContent = delim === "\t" ? "TSV" : "CSV";

    const csvHost = document.createElement("div");
    csvHost.style.display = "flex";
    csvHost.style.flexDirection = "column";
    csvHost.style.flex = "1 1 auto";
    csvHost.style.minHeight = "0";
    stage.appendChild(csvHost);
    activeFormattedHost = csvHost;

    const search = document.createElement("input");
    search.type = "search";
    search.className = "__edgey-fmt-search";
    search.placeholder = "Filter rows or col:value…";

    const delimSel = document.createElement("select");
    delimSel.className = "__edgey-fmt-select";
    for (const [val, lbl] of [[",", "Comma (,)"], ["\t", "Tab (\\t)"], [";", "Semicolon (;)"], ["|", "Pipe (|)"]]) {
      const opt = document.createElement("option");
      opt.value = val;
      opt.textContent = lbl;
      if (val === delim) opt.selected = true;
      delimSel.appendChild(opt);
    }

    const headerBtn = mkBtn("Header Row", () => {
      hasHeader = !hasHeader;
      headerBtn.classList.toggle("active", hasHeader);
      rebuildGrid();
    });
    headerBtn.classList.add("active");

    let rowIdx = null;
    let gridCtrl = null;
    let lru = new Map();

    function getParsedRow(r) {
      let cached = lru.get(r);
      if (cached) {
        lru.delete(r);
        lru.set(r, cached);
        return cached;
      }
      cached = parseCsvRow(rawText, rowIdx.starts[r], rowIdx.ends[r], delim);
      if (lru.size >= 512) {
        lru.delete(lru.keys().next().value);
      }
      lru.set(r, cached);
      return cached;
    }

    function csvEscape(v) {
      const s = v == null ? "" : String(v);
      if (s.includes(delim) || s.includes('"') || s.includes("\n") || s.includes("\r")) {
        return `"${s.replace(/"/g, '""')}"`;
      }
      return s;
    }

    function getActiveConfig() {
      const dataOffset = hasHeader && rowIdx.count > 0 ? 1 : 0;
      const firstRow = rowIdx.count > 0 ? parseCsvRow(rawText, rowIdx.starts[0], rowIdx.ends[0], delim) : [];
      const colNames = hasHeader
        ? firstRow.map((h, i) => h || `col_${i + 1}`)
        : firstRow.map((_, i) => `col_${i + 1}`);
      return { dataOffset, colNames };
    }

    const copyCsvBtn = mkBtn("Copy CSV", () => {
      if (!gridCtrl || !rowIdx) return;
      const idxs = gridCtrl.getViewIndices();
      const { dataOffset, colNames } = getActiveConfig();
      const limit = Math.min(idxs.length, MAX_EXPORT_ROWS);
      const lines = [];
      if (hasHeader) lines.push(colNames.map(csvEscape).join(delim));
      for (let i = 0; i < limit; i++) {
        const r = dataOffset + idxs[i];
        lines.push(rawText.slice(rowIdx.starts[r], rowIdx.ends[r]));
      }
      copyText(lines.join("\n"));
      flashToast(
        idxs.length > limit
          ? `Copied first ${formatNum(limit)} of ${formatNum(idxs.length)} rows`
          : `Copied ${formatNum(limit)} rows as CSV`
      );
    });

    const copyJsonBtn = mkBtn("Copy JSON", () => {
      if (!gridCtrl || !rowIdx) return;
      const idxs = gridCtrl.getViewIndices();
      const { dataOffset, colNames } = getActiveConfig();
      const limit = Math.min(idxs.length, MAX_EXPORT_ROWS);
      const arr = [];
      for (let i = 0; i < limit; i++) {
        const vals = getParsedRow(dataOffset + idxs[i]);
        const obj = {};
        for (let c = 0; c < colNames.length; c++) obj[colNames[c]] = vals[c] || "";
        arr.push(obj);
      }
      copyText(JSON.stringify(arr, null, 2));
      flashToast(
        idxs.length > limit
          ? `Copied first ${formatNum(limit)} of ${formatNum(idxs.length)} rows as JSON`
          : `Copied ${formatNum(limit)} rows as JSON`
      );
    });

    bar.appendChild(search);
    bar.appendChild(delimSel);
    bar.appendChild(headerBtn);
    bar.appendChild(copyCsvBtn);
    bar.appendChild(copyJsonBtn);
    bar.appendChild(toggleRawBtn);

    function rebuildGrid() {
      if (!rowIdx) return;
      lru.clear();
      const { dataOffset, colNames } = getActiveConfig();
      const dataCount = Math.max(0, rowIdx.count - dataOffset);
      meta.textContent = `${formatBytes(rawText.length)} · ${formatNum(dataCount)} rows · ${colNames.length} cols`;
      badge.textContent = delim === "\t" ? "TSV" : "CSV";

      const gridOpts = {
        rowCount: dataCount,
        colNames,
        getCell(rIdx, cIdx) {
          const vals = getParsedRow(dataOffset + rIdx);
          return cIdx < vals.length ? vals[cIdx] : "";
        },
        getRowValues(rIdx) {
          return getParsedRow(dataOffset + rIdx);
        },
        rawRowSlice(rIdx) {
          const rr = dataOffset + rIdx;
          return rawText.slice(rowIdx.starts[rr], rowIdx.ends[rr]);
        },
      };
      if (!gridCtrl) {
        csvHost.innerHTML = "";
        gridCtrl = mountVirtualGrid(csvHost, gridOpts);
      } else {
        gridCtrl.updateData(gridOpts);
      }
      if (search.value.trim()) {
        gridCtrl.applyFilter(search.value, updateCount);
      }
    }

    function updateCount(m, tot, busy) {
      const cols = getActiveConfig().colNames.length;
      if (search.value.trim()) {
        meta.textContent = `${formatBytes(rawText.length)} · ${formatNum(m)} / ${formatNum(tot)} rows${busy ? "…" : ""} · ${cols} cols`;
      } else {
        meta.textContent = `${formatBytes(rawText.length)} · ${formatNum(tot)} rows · ${cols} cols`;
      }
    }

    let filterTimer = null;
    search.addEventListener("input", () => {
      clearTimeout(filterTimer);
      filterTimer = setTimeout(() => {
        if (gridCtrl) gridCtrl.applyFilter(search.value, updateCount);
      }, 120);
    });

    delimSel.addEventListener("change", () => {
      delim = delimSel.value;
      indexAndMount();
    });

    function indexAndMount() {
      lru.clear();
      if (rawText.length <= LARGE_FILE_BYTES) {
        rowIdx = indexCsvRowsSync(rawText, delim);
        rebuildGrid();
        return;
      }
      const state = {
        delimCode: delim.charCodeAt(0),
        pos: 0,
        inQuotes: false,
        rowStart: 0,
        starts: new Int32Array(Math.min(262144, (rawText.length >> 6) + 64)),
        ends: new Int32Array(Math.min(262144, (rawText.length >> 6) + 64)),
        count: 0,
        done: false,
      };
      const step = () => {
        indexCsvRange(rawText, state, 2_000_000);
        if (!state.done) {
          showProgress(`Indexing rows (${formatNum(state.count)})…`, state.pos / rawText.length);
          requestAnimationFrame(step);
        } else {
          rowIdx = {
            starts: state.starts.subarray(0, state.count),
            ends: state.ends.subarray(0, state.count),
            count: state.count,
          };
          csvHost.innerHTML = "";
          if (gridCtrl) {
            gridCtrl.destroy();
            gridCtrl = null;
          }
          rebuildGrid();
        }
      };
      showProgress("Indexing CSV…", 0);
      requestAnimationFrame(step);
    }

    indexAndMount();
  }

  // --- Mode 3: Markdown ---

  function startMarkdownMode() {
    badge.textContent = "MARKDOWN";
    const { blocks, headings } = parseMarkdownBlocks(rawText);
    meta.textContent = `${formatBytes(rawText.length)} · ${formatNum(blocks.length)} blocks`;

    const shell = document.createElement("div");
    shell.className = "__emd-shell";
    const toc = document.createElement("aside");
    toc.className = "__emd-toc hidden";
    const scroll = document.createElement("div");
    scroll.className = "__emd-scroll";
    const article = document.createElement("article");
    article.className = "__emd-body";
    scroll.appendChild(article);
    shell.appendChild(toc);
    shell.appendChild(scroll);
    stage.appendChild(shell);
    activeFormattedHost = shell;

    const search = document.createElement("input");
    search.type = "search";
    search.className = "__edgey-fmt-search";
    search.placeholder = "Filter sections…";

    const tocBtn = mkBtn("TOC", () => {
      const hidden = toc.classList.toggle("hidden");
      tocBtn.classList.toggle("active", !hidden);
    });
    if (headings.length >= 4 && window.innerWidth >= 1000) {
      toc.classList.remove("hidden");
      tocBtn.classList.add("active");
    }

    const copyBtn = mkBtn("Copy Raw", () => {
      copyText(rawText);
      flashToast("Copied Markdown");
    });

    bar.appendChild(search);
    bar.appendChild(tocBtn);
    bar.appendChild(copyBtn);
    bar.appendChild(toggleRawBtn);

    // Populate TOC
    let tocHtml = "";
    for (const h of headings) {
      const indent = (h.level - 1) * 12;
      tocHtml += `<a class="__emd-toc-item" data-target="${escHtml(h.id)}" style="padding-left:${8 + indent}px">${escHtml(h.text)}</a>`;
    }
    toc.innerHTML = tocHtml || `<div style="color:#64748b;padding:8px">No headings</div>`;
    toc.addEventListener("click", (e) => {
      const a = e.target.closest(".__emd-toc-item");
      if (!a) return;
      const el = document.getElementById(a.dataset.target);
      if (el) el.scrollIntoView({ behavior: "smooth", block: "start" });
    });

    // Delegated Copy button for code blocks
    article.addEventListener("click", (e) => {
      const btn = e.target.closest(".__emd-code-copy");
      if (!btn) return;
      const code = btn.closest(".__emd-code-wrap")?.querySelector("pre code");
      if (code) {
        copyText(code.textContent || "");
        btn.textContent = "Copied";
        setTimeout(() => { btn.textContent = "Copy"; }, 1200);
      }
    });

    // Chunked incremental rendering
    const chunks = [];
    for (let i = 0; i < blocks.length; i += MD_CHUNK_SIZE) {
      chunks.push(blocks.slice(i, i + MD_CHUNK_SIZE));
    }
    const chunkEls = [];
    function appendChunk(cIdx) {
      const sec = document.createElement("section");
      sec.className = "__emd-chunk";
      const html = chunks[cIdx].map(renderMarkdownBlockHtml).join("\n");
      sec.innerHTML = html;
      sec.dataset.text = (sec.textContent || "").toLowerCase();
      article.appendChild(sec);
      chunkEls.push(sec);
    }

    const syncCount = Math.min(chunks.length, MD_SYNC_CHUNKS);
    for (let c = 0; c < syncCount; c++) appendChunk(c);
    let nextChunk = syncCount;
    const pump = () => {
      if (nextChunk >= chunks.length) return;
      const t0 = performance.now();
      while (nextChunk < chunks.length && performance.now() - t0 < 10) {
        appendChunk(nextChunk++);
      }
      if (nextChunk < chunks.length) requestAnimationFrame(pump);
    };
    if (nextChunk < chunks.length) requestAnimationFrame(pump);

    let filterTimer = null;
    search.addEventListener("input", () => {
      clearTimeout(filterTimer);
      filterTimer = setTimeout(() => {
        const q = search.value.trim().toLowerCase();
        for (const sec of chunkEls) {
          if (!q) sec.classList.remove("__emd-dim");
          else sec.classList.toggle("__emd-dim", !sec.dataset.text.includes(q));
        }
        for (const item of toc.querySelectorAll(".__emd-toc-item")) {
          if (!q) item.style.display = "";
          else item.style.display = (item.textContent || "").toLowerCase().includes(q) ? "" : "none";
        }
      }, 120);
    });
  }

  function resetBarForModeSwitch() {
    while (bar.children.length > 2) {
      bar.removeChild(bar.lastChild);
    }
    stage.innerHTML = "";
    rawHost = null;
    rawLinesIdx = null;
    showingRaw = false;
    toggleRawBtn.textContent = "Raw";
    toggleRawBtn.classList.remove("active");
  }

  function startJwtMode() {
    const jwt = tryParseJwt(rawText);
    if (!jwt) {
      startPlainTextMode();
      return;
    }
    badge.textContent = "JWT";
    meta.textContent = `${formatBytes(rawText.length)} · ${jwt.alg}`;

    const pill = document.createElement("span");
    const pillCls = jwt.status === "valid" ? "valid" : jwt.status === "expired" ? "expired" : "warn";
    pill.className = `__ejwt-pill ${pillCls}`;
    pill.textContent = jwt.statusText;

    bar.appendChild(pill);
    bar.appendChild(mkBtn("Copy Header", () => {
      copyText(JSON.stringify(jwt.header, null, 2));
      flashToast("Copied JWT header");
    }));
    bar.appendChild(mkBtn("Copy Payload", () => {
      copyText(JSON.stringify(jwt.payload, null, 2));
      flashToast("Copied JWT payload");
    }));
    bar.appendChild(mkBtn("Copy Decoded", () => {
      copyText(JSON.stringify({ header: jwt.header, payload: jwt.payload }, null, 2));
      flashToast("Copied decoded JWT");
    }));
    bar.appendChild(toggleRawBtn);

    const sc = document.createElement("div");
    sc.className = "__ejwt-scroll";
    const inner = document.createElement("div");
    inner.className = "__ejwt-inner";
    sc.appendChild(inner);
    stage.appendChild(sc);
    activeFormattedHost = sc;

    const summaryItems = [];
    if (jwt.payload.iss) summaryItems.push(["Issuer", String(jwt.payload.iss)]);
    if (jwt.payload.sub) summaryItems.push(["Subject", String(jwt.payload.sub)]);
    if (jwt.payload.aud) summaryItems.push(["Audience", Array.isArray(jwt.payload.aud) ? jwt.payload.aud.join(", ") : String(jwt.payload.aud)]);
    if (jwt.header.kid) summaryItems.push(["Key ID", String(jwt.header.kid)]);
    if (summaryItems.length > 0) {
      const sum = document.createElement("div");
      sum.className = "__ejwt-summary";
      sum.innerHTML = summaryItems
        .map(([k, v]) => `<span class="__ejwt-chip"><b>${escHtml(k)}</b>${escHtml(v)}</span>`)
        .join("");
      inner.appendChild(sum);
    }

    function renderAnnotatedObject(obj) {
      const tsClaims = new Set(["exp", "iat", "nbf", "auth_time"]);
      const keys = Object.keys(obj);
      let html = `<span class="__ej-punct">{</span>\n`;
      keys.forEach((k, idx) => {
        const v = obj[k];
        const comma = idx < keys.length - 1 ? "," : "";
        let vHtml;
        if (v === null) vHtml = `<span class="__ej-null">null</span>`;
        else if (typeof v === "string") vHtml = `<span class="__ej-str">${escHtml(JSON.stringify(v))}</span>`;
        else if (typeof v === "number") vHtml = `<span class="__ej-num">${v}</span>`;
        else if (typeof v === "boolean") vHtml = `<span class="__ej-bool">${v}</span>`;
        else vHtml = `<span class="__ej-str">${escHtml(JSON.stringify(v, null, 2))}</span>`;
        let tsNote = "";
        if (tsClaims.has(k) && typeof v === "number" && Number.isFinite(v)) {
          try {
            const d = new Date(v * 1000);
            if (!Number.isNaN(d.getTime())) {
              tsNote = `<span class="__ejwt-ts">// ${escHtml(d.toISOString().replace("T", " ").replace(".000Z", " UTC"))}</span>`;
            }
          } catch (_) {}
        }
        html += `  <span class="__ej-key">${escHtml(JSON.stringify(k))}</span><span class="__ej-punct">: </span>${vHtml}<span class="__ej-punct">${comma}</span>${tsNote}\n`;
      });
      html += `<span class="__ej-punct">}</span>`;
      return html;
    }

    function addCard(title, bodyHtml, rightText) {
      const card = document.createElement("div");
      card.className = "__ejwt-card";
      card.innerHTML = `<div class="__ejwt-card-head"><span>${escHtml(title)}</span><span style="font-weight:400;color:#64748b">${escHtml(rightText || "")}</span></div><div class="__ejwt-card-body">${bodyHtml}</div>`;
      inner.appendChild(card);
    }

    addCard("HEADER", renderAnnotatedObject(jwt.header), jwt.header.typ || "JWT");
    addCard("PAYLOAD", renderAnnotatedObject(jwt.payload), `${Object.keys(jwt.payload).length} claims`);
    addCard(
      "SIGNATURE",
      jwt.signature
        ? `<span class="__ej-str">${escHtml(jwt.signature)}</span>`
        : `<span class="__ej-null">(unsigned)</span>`,
      `${jwt.sigByteLen} bytes · not verified locally`
    );
  }

  function startBase64Mode() {
    const res = tryDecodeBase64Text(rawText);
    if (!res) {
      startPlainTextMode();
      return;
    }
    badge.textContent = "BASE64";
    meta.textContent = `${formatBytes(rawText.length)} → ${formatBytes(res.bytes.length)} decoded${res.mime ? ` · ${res.mime}` : ""}`;

    let showHex = false;
    const modeBtn = mkBtn("Hex", () => {
      showHex = !showHex;
      modeBtn.textContent = showHex ? "UTF-8" : "Hex";
      modeBtn.classList.toggle("active", showHex);
      if (showHex) {
        const lines = [];
        const maxBytes = Math.min(res.bytes.length, 65536);
        for (let off = 0; off < maxBytes; off += 16) {
          const hexParts = [];
          let ascii = "";
          for (let j = 0; j < 16; j++) {
            if (off + j < maxBytes) {
              const b = res.bytes[off + j];
              hexParts.push(b.toString(16).padStart(2, "0").toUpperCase());
              ascii += b >= 32 && b < 127 ? String.fromCharCode(b) : ".";
            } else {
              hexParts.push("  ");
              ascii += " ";
            }
          }
          lines.push(`${off.toString(16).padStart(6, "0")}  ${hexParts.join(" ")}  ${ascii}`);
        }
        preBody.textContent = lines.join("\n") + (res.bytes.length > maxBytes ? `\n… (${res.bytes.length - maxBytes} more bytes)` : "");
      } else {
        preBody.textContent = res.text;
      }
    });

    bar.appendChild(modeBtn);
    bar.appendChild(mkBtn("Copy Decoded", () => {
      copyText(res.text);
      flashToast("Copied decoded text");
    }));
    bar.appendChild(toggleRawBtn);

    const sc = document.createElement("div");
    sc.className = "__ejwt-scroll";
    const inner = document.createElement("div");
    inner.className = "__ejwt-inner";
    sc.appendChild(inner);
    stage.appendChild(sc);
    activeFormattedHost = sc;

    // Detect if decoded payload is itself structured data
    const decHead = res.text.slice(0, 8192);
    const decMode = detectClipboardMode(decHead, res.text);
    if (decMode === "json" || decMode === "jsonl" || decMode === "csv" || decMode === "markdown" || decMode === "jwt") {
      const banner = document.createElement("div");
      banner.className = "__eb64-banner";
      const label = document.createElement("span");
      label.textContent = `Decoded content looks like ${decMode.toUpperCase()}.`;
      const openBtn = mkBtn(`Open as ${decMode.toUpperCase()}`, () => {
        rawText = res.text;
        resetBarForModeSwitch();
        if (decMode === "jwt") startJwtMode();
        else if (decMode === "json" || decMode === "jsonl") startJsonMode(decMode);
        else if (decMode === "csv") startCsvMode();
        else if (decMode === "markdown") startMarkdownMode();
      });
      banner.appendChild(label);
      banner.appendChild(openBtn);
      inner.appendChild(banner);
    }

    const card = document.createElement("div");
    card.className = "__ejwt-card";
    const preBody = document.createElement("div");
    preBody.className = "__ejwt-card-body";
    preBody.textContent = res.text;
    card.innerHTML = `<div class="__ejwt-card-head"><span>DECODED PAYLOAD</span><span>${formatNum(res.bytes.length)} bytes</span></div>`;
    card.appendChild(preBody);
    inner.appendChild(card);
  }

  function startPlainTextMode() {
    badge.textContent = "CLIPBOARD";
    const idx = indexCsvRowsSync(rawText, "\n");
    meta.textContent = `${formatBytes(rawText.length)} · ${formatNum(idx.count)} lines`;

    const host = document.createElement("div");
    host.style.display = "flex";
    host.style.flexDirection = "column";
    host.style.flex = "1 1 auto";
    host.style.minHeight = "0";
    stage.appendChild(host);
    activeFormattedHost = host;

    const search = document.createElement("input");
    search.type = "search";
    search.className = "__edgey-fmt-search";
    search.placeholder = "Filter lines…";

    bar.appendChild(search);
    bar.appendChild(mkBtn("Copy All", () => {
      copyText(rawText);
      flashToast("Copied text");
    }));

    let viewLines = null;
    const vl = createVirtualList(host, RAW_LINE_HEIGHT, (layer, start, end) => {
      let html = "";
      for (let i = start; i < end; i++) {
        const li = viewLines ? viewLines[i] : i;
        html += `<div class="__eraw-row"><span class="__eraw-ln">${li + 1}</span><span class="__eraw-tx">${escHtml(rawText.slice(idx.starts[li], idx.ends[li]))}</span></div>`;
      }
      layer.innerHTML = html;
    });
    vl.setCount(idx.count);

    let filterTimer = null;
    search.addEventListener("input", () => {
      clearTimeout(filterTimer);
      filterTimer = setTimeout(() => {
        const q = search.value.trim().toLowerCase();
        if (!q) {
          viewLines = null;
          meta.textContent = `${formatBytes(rawText.length)} · ${formatNum(idx.count)} lines`;
          vl.setCount(idx.count);
          return;
        }
        const matched = [];
        for (let i = 0; i < idx.count; i++) {
          if (rawText.slice(idx.starts[i], idx.ends[i]).toLowerCase().includes(q)) {
            matched.push(i);
          }
        }
        viewLines = matched;
        meta.textContent = `${formatBytes(rawText.length)} · ${formatNum(matched.length)} / ${formatNum(idx.count)} lines`;
        vl.setCount(matched.length);
      }, 120);
    });
  }

  if (mode === "jwt") startJwtMode();
  else if (mode === "json" || mode === "jsonl") startJsonMode(mode);
  else if (mode === "csv") startCsvMode();
  else if (mode === "base64") startBase64Mode();
  else if (mode === "markdown") startMarkdownMode();
  else startPlainTextMode();
})();
