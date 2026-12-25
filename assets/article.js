// Finds the main text of a page. Shared by reader mode and read later.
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

function findArticle() {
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
  return best || document.body;
}

function extractArticle(source = findArticle()) {
  const clone = source.cloneNode(true);
  // The copy forgets which image the page picked, so keep that address.
  const shown = source.querySelectorAll("img");
  clone.querySelectorAll("img").forEach((img, i) => {
    const src = shown[i] && shown[i].currentSrc;
    if (!src) return;
    img.removeAttribute("srcset");
    img.setAttribute("src", src);
    const picture = img.closest("picture");
    if (picture) picture.querySelectorAll("source").forEach((s) => s.remove());
  });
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
  return { title, node: clone, site: location.hostname.replace(/^www\./, "") };
}
