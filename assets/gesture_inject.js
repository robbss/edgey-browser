(() => {
  if (window.__edgeyGestureInstalled) return;
  window.__edgeyGestureInstalled = true;

  const DEADZONE = 18;
  let state = null;
  let suppressNextContextMenu = false;

  function detectContext(target) {
    if (!target || !target.closest) {
      return { kind: "page", url: "", text: "" };
    }

    const link = target.closest("a[href]");
    if (link && link.href) {
      return { kind: "link", url: link.href, text: (link.textContent || "").trim() };
    }

    const img = target.closest("img");
    if (img) {
      const src = img.currentSrc || img.src || "";
      return { kind: "image", url: src, text: "" };
    }

    try {
      const sel = window.getSelection ? String(window.getSelection()).trim() : "";
      if (sel.length > 0) {
        return { kind: "text", url: "", text: sel };
      }
    } catch (_) {}

    return { kind: "page", url: "", text: "" };
  }

  function postGesture(payload) {
    try {
      if (window.chrome && window.chrome.webview) {
        window.chrome.webview.postMessage(JSON.stringify(payload));
      }
    } catch (_) {}
  }

  window.addEventListener(
    "mousedown",
    (e) => {
      if (
        e.button === 1 ||
        (e.button === 0 &&
          (e.ctrlKey || e.metaKey) &&
          e.target &&
          e.target.closest &&
          e.target.closest("a[href]"))
      ) {
        postGesture({ type: "bg_open_hint" });
      }
      if (e.button !== 2) return;
      if (window.__edgeyGesturesEnabled === false) return;
      suppressNextContextMenu = false;
      state = {
        startX: e.clientX,
        startY: e.clientY,
        lastX: e.clientX,
        lastY: e.clientY,
        stroke: "",
        moved: false,
        shift: !!e.shiftKey,
        context: detectContext(e.target),
      };
    },
    true
  );

  window.addEventListener(
    "mousemove",
    (e) => {
      if (!state) return;
      if ((e.buttons & 2) === 0) {
        state = null;
        return;
      }

      const dx = e.clientX - state.lastX;
      const dy = e.clientY - state.lastY;
      const dist = Math.hypot(dx, dy);
      if (dist < DEADZONE) return;

      state.moved = true;
      suppressNextContextMenu = true;

      let dir;
      if (Math.abs(dx) >= Math.abs(dy)) {
        dir = dx > 0 ? "R" : "L";
      } else {
        dir = dy > 0 ? "D" : "U";
      }

      if (state.stroke.length === 0 || state.stroke[state.stroke.length - 1] !== dir) {
        state.stroke += dir;
      }

      state.lastX = e.clientX;
      state.lastY = e.clientY;
    },
    true
  );

  window.addEventListener(
    "mouseup",
    (e) => {
      if (!state || e.button !== 2) return;
      const current = state;
      state = null;

      if (current.moved && current.stroke.length > 0) {
        suppressNextContextMenu = true;
        postGesture({
          type: "gesture",
          stroke: current.stroke,
          shift: current.shift || !!e.shiftKey,
          context: current.context,
        });
      }
    },
    true
  );

  window.addEventListener(
    "contextmenu",
    (e) => {
      if (suppressNextContextMenu || (state && state.moved)) {
        e.preventDefault();
        e.stopPropagation();
        suppressNextContextMenu = false;
      }
    },
    true
  );

  window.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape" && state) {
        state = null;
        suppressNextContextMenu = true;
      }
    },
    true
  );
})();
