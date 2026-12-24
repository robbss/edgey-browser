// Reports the class and id names used on the page, each one once, so that Edgey can answer with
// the few any-site hiding rules that could match. The full lists are too big for every page.
// Runs when the page starts, and again when it has loaded to pick up anything missed.
(() => {
  if (window.__edgeyGeneric) {
    window.__edgeyGeneric.refresh();
    return;
  }
  const MIN_GAP_MS = 16;
  // Lets a late answer for the previous page be told apart from one for this page.
  const pageId = Math.floor(Math.random() * 0xffffffff);
  const seenClasses = new Set();
  const seenIds = new Set();
  const sheet = new CSSStyleSheet();
  let classes = [];
  let ids = [];
  let lastSent = -Infinity;
  let timer = 0;

  const readNames = (el) => {
    const id = el.getAttribute("id");
    if (id && !seenIds.has(id)) {
      seenIds.add(id);
      ids.push(id);
    }
    const attr = el.getAttribute("class");
    if (!attr || seenClasses.has(attr)) return;
    for (const name of attr.split(/\s+/)) {
      if (name && !seenClasses.has(name)) {
        seenClasses.add(name);
        classes.push(name);
      }
    }
    seenClasses.add(attr);
  };

  const send = () => {
    timer = 0;
    if (!classes.length && !ids.length) return;
    lastSent = performance.now();
    const msg = JSON.stringify({ type: "page_names", page: pageId, classes, ids });
    classes = [];
    ids = [];
    window.chrome?.webview?.postMessage(msg);
  };

  const sendSoon = () => {
    if (timer || (!classes.length && !ids.length)) return;
    const wait = lastSent + MIN_GAP_MS - performance.now();
    if (wait <= 0) send();
    else timer = setTimeout(send, wait);
  };

  const adopt = () => {
    if (sheet.cssRules.length && !document.adoptedStyleSheets.includes(sheet)) {
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    }
  };

  const refresh = () => {
    document.querySelectorAll("[class],[id]").forEach(readNames);
    sendSoon();
    adopt();
  };

  const hide = (page, selectors) => {
    if (page !== pageId) return;
    for (const selector of selectors) {
      try {
        sheet.insertRule(selector + " { display: none !important; }", sheet.cssRules.length);
      } catch (_) {
        // Not a selector this browser supports.
      }
    }
    adopt();
  };

  new MutationObserver((records) => {
    // The parser reports a parent and then each of its children, so skip what was already read.
    const read = new Set();
    for (const record of records) {
      if (record.type === "attributes") {
        readNames(record.target);
        continue;
      }
      for (const node of record.addedNodes) {
        if (node.nodeType !== 1 || read.has(node)) continue;
        read.add(node);
        readNames(node);
        if (!node.firstElementChild) continue;
        for (const el of node.getElementsByTagName("*")) {
          read.add(el);
          readNames(el);
        }
      }
    }
    sendSoon();
  }).observe(document, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeFilter: ["class", "id"],
  });

  Object.defineProperty(window, "__edgeyGeneric", { value: { refresh, hide } });
  refresh();
})();
