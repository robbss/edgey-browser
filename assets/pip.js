(async () => {
  const docs = [];
  const videos = [];
  let blockedFrame = false;
  const visit = (root) => {
    for (const el of root.querySelectorAll("*")) {
      if (el.shadowRoot) visit(el.shadowRoot);
      if (el.tagName === "VIDEO") videos.push(el);
      if (el.tagName !== "IFRAME") continue;
      let inner = null;
      try { inner = el.contentDocument; } catch (_) {}
      if (inner) {
        docs.push(inner);
        visit(inner);
      } else if (el.offsetWidth >= 200 && el.offsetHeight >= 110) {
        blockedFrame = true;
      }
    }
  };
  docs.push(document);
  visit(document);

  const open = docs.find((d) => d.pictureInPictureElement);
  if (open) {
    await open.exitPictureInPicture();
    return "closed";
  }
  const score = (v) => {
    const r = v.getBoundingClientRect();
    return r.width * r.height + (v.paused || v.ended ? 0 : 1e9);
  };
  const video = videos
    .filter((v) => v.readyState >= 1 && v.videoWidth > 0)
    .sort((a, b) => score(b) - score(a))[0];
  if (!video) return blockedFrame ? "frame" : "none";
  video.disablePictureInPicture = false;
  try {
    await video.requestPictureInPicture();
    return "open";
  } catch (_) {
    return "refused";
  }
})()
