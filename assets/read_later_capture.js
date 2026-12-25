// Returns the article as plain HTML without scripts, styles or image files. Each image keeps only
// its number in `images`, so the app can store the file that the page already loaded.
return (async () => {
  const MAX_IMAGES = 80;
  const source = findArticle();

  // Images further down are often not loaded yet. Ask for them now, but don't wait long.
  const pending = [...source.querySelectorAll("img")].slice(0, MAX_IMAGES).map((img) => {
    const later = img.dataset.src || img.dataset.original || img.dataset.lazySrc;
    if (later && img.naturalWidth <= 2) img.src = later;
    img.loading = "eager";
    if (img.complete) return null;
    return new Promise((done) => {
      img.addEventListener("load", done, { once: true });
      img.addEventListener("error", done, { once: true });
    });
  });
  await Promise.race([Promise.all(pending), new Promise((done) => setTimeout(done, 3000))]);

  const article = extractArticle(source);
  const root = article.node;
  root
    .querySelectorAll("video, audio, source, track, object, embed, canvas, input, select, textarea, template, link, meta, base, dialog, [hidden]")
    .forEach((n) => n.remove());

  const images = [];
  root.querySelectorAll("img").forEach((img) => {
    const src = img.src || "";
    const tiny = ["width", "height"].some((a) => /^[012]$/.test(img.getAttribute(a) || ""));
    if (tiny || images.length >= MAX_IMAGES || !/^(https?:|data:image\/)/i.test(src)) {
      img.remove();
      return;
    }
    img.setAttribute("data-image", String(images.length));
    images.push(src);
  });

  const KEEP = new Set(["href", "alt", "title", "data-image", "colspan", "rowspan", "start", "lang", "dir", "datetime"]);
  const here = location.href.split("#")[0];
  root.querySelectorAll("*").forEach((n) => {
    for (const attr of [...n.attributes]) {
      if (!KEEP.has(attr.name)) n.removeAttribute(attr.name);
    }
    const href = n.getAttribute("href");
    if (href !== null && (!/^(https?:|mailto:)/i.test(href) || href.split("#")[0] === here)) {
      n.removeAttribute("href");
    }
  });

  const words = [];
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {
    const part = walker.currentNode.nodeValue.trim();
    if (part) words.push(part);
  }
  return {
    url: location.href,
    title: article.title.slice(0, 500),
    site: article.site,
    html: root.innerHTML,
    text: words.join(" ").replace(/\s+/g, " "),
    images,
  };
})();
