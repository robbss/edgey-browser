// What the AI tools do inside a page. The file is one expression that gives the functions at the end.
(() => {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const clean = s => (s || '').replace(/\s+/g, ' ').trim();
  const cut = (s, n) => s.length > n ? s.slice(0, n) + '…' : s;
  const tagOf = el => el.tagName.toUpperCase();
  const fail = error => ({ ok: false, error });

  // The document of a frame from the same site, or null.
  const inside = frame => { try { return frame.contentDocument; } catch { return null; } };
  const isFrame = el => ['IFRAME', 'FRAME'].includes(tagOf(el));
  // The parent as the page is drawn: out of shadow trees and frames too.
  const up = el => el.assignedSlot || el.parentElement || el.getRootNode().host || el.ownerDocument.defaultView?.frameElement || null;
  const holds = (outer, el) => { for (; el; el = up(el)) if (el === outer) return true; return false; };
  const kids = n => n.shadowRoot ? n.shadowRoot.childNodes
    : n.tagName === 'SLOT' && n.assignedNodes().length ? n.assignedNodes({ flatten: true }) : n.childNodes;

  // Not for opacity: a see-through control still works.
  const shown = el => {
    if (el.checkVisibility({ visibilityProperty: true })) return true;
    if (getComputedStyle(el).display !== 'contents') return false;
    const parent = up(el);
    return !parent || shown(parent);
  };

  // An element can have no size of its own while what is in it does.
  const sized = r => r.width >= 1 && r.height >= 1;
  const boxOf = el => {
    const r = el.getBoundingClientRect();
    if (sized(r)) return r;
    for (const c of el.querySelectorAll('*')) {
      const q = c.getBoundingClientRect();
      if (sized(q) && shown(c)) return q;
    }
    return r;
  };

  const frameStart = f => {
    const r = f.getBoundingClientRect(), s = getComputedStyle(f);
    return [r.left + f.clientLeft + (parseFloat(s.paddingLeft) || 0), r.top + f.clientTop + (parseFloat(s.paddingTop) || 0)];
  };
  // Where the element's document starts in the window.
  const offsetOf = el => {
    let x = 0, y = 0;
    for (let f = el.ownerDocument.defaultView?.frameElement; f; f = f.ownerDocument.defaultView?.frameElement) {
      const [l, t] = frameStart(f);
      x += l; y += t;
    }
    return [x, y];
  };

  // The innermost element at a point, also in open shadow trees and frames from the same site.
  const at = (x, y) => {
    let el = document.elementFromPoint(x, y);
    while (el) {
      const inner = el.shadowRoot?.elementFromPoint(x, y);
      if (inner && inner !== el && inner.getRootNode() === el.shadowRoot) { el = inner; continue; }
      const doc = isFrame(el) && inside(el);
      if (!doc) break;
      const [l, t] = frameStart(el), next = doc.elementFromPoint(x - l, y - t);
      if (!next) break;
      x -= l; y -= t; el = next;
    }
    return el;
  };

  const activeElement = () => {
    let el = document.activeElement;
    for (;;) {
      const next = el?.shadowRoot?.activeElement || (el && isFrame(el) && inside(el)?.activeElement);
      if (!next) return el;
      el = next;
    }
  };

  // The element as an error message names it.
  const describe = el => {
    const id = el.getAttribute('id'), cls = clean(el.getAttribute('class')).split(' ')[0];
    const text = clean(el.getAttribute('aria-label') || el.innerText);
    return `<${el.tagName.toLowerCase()}${id ? '#' + id : cls ? '.' + cls : ''}>` + (text ? ` "${cut(text, 40)}"` : '');
  };

  // The refs given out on this page. An element keeps its ref for as long as it exists, and
  // `base` keeps the numbers of earlier pages in the tab from coming back.
  const memory = (base = 1) => {
    const m = window.__edgeyRefs ||= { ids: new WeakMap(), els: new Map(), next: 1, last: [] };
    m.next = Math.max(m.next, base);
    return m;
  };
  const refOf = (m, el) => {
    let ref = m.ids.get(el);
    if (!ref) {
      m.ids.set(el, ref = 'e' + m.next++);
      m.els.set(ref, new WeakRef(el));
    }
    return ref;
  };

  const find = (ref, sel) => {
    if (ref) {
      const known = window.__edgeyRefs?.els.get(ref), el = known?.deref();
      if (el?.isConnected && el.ownerDocument.defaultView) return { el };
      if (known) return fail(`Ref @${ref} is stale: the page removed or replaced that element. Run snapshot again.`);
      if (!sel) return fail(`Ref @${ref} not found on this page. Run snapshot again.`);
    }
    if (!sel) return fail('Pass a ref from snapshot or a CSS selector.');
    try {
      const el = document.querySelector(sel);
      return el ? { el } : fail('Selector not found: ' + sel);
    } catch {
      return fail('Not a valid CSS selector: ' + sel);
    }
  };

  // For parameters that take a ref or a selector.
  const lookUp = target => /^@?e\d+$/.test(target) ? find(target.replace('@', ''), '') : find('', target);

  const isOff = el => el.matches(':disabled');
  const CLICKABLE = 'a[href],button,summary,label,input,select,textarea,[onclick],[role=button],[role=link],[role=menuitem],[role=tab],[role=option],[role=checkbox],[role=radio],[role=switch]';
  // Whether a click that lands on `hit` does what a click on `el` would.
  const reaches = (el, hit) => {
    if (!hit) return false;
    if (holds(el, hit) || (tagOf(el) === 'LABEL' && el.control === hit)) return true;
    const target = hit.closest(CLICKABLE);
    return !!target && (target.control === el || target === el.closest(CLICKABLE));
  };

  // A point where the mouse really reaches the element, or why there is none.
  const pointOn = (el, hover, stay) => {
    if (!hover && isOff(el)) return fail(`${describe(el)} is disabled.`);
    if (!shown(el)) return fail(`${describe(el)} is hidden.`);
    if (!stay) el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    const [ox, oy] = offsetOf(el);
    let rects = [...el.getClientRects()].filter(sized).slice(0, 8);
    if (!rects.length) rects = [boxOf(el)].filter(sized);
    if (!rects.length) return fail(`${describe(el)} has no size on the page.`);
    const parts = rects.map(r => ({
      l: Math.max(r.left + ox, 0), t: Math.max(r.top + oy, 0),
      r: Math.min(r.right + ox, innerWidth), b: Math.min(r.bottom + oy, innerHeight),
    })).filter(p => p.r - p.l >= 1 && p.b - p.t >= 1);
    if (!parts.length) return fail(`${describe(el)} is outside the part of the page that can be scrolled to.`);
    let cover = null;
    for (const [fx, fy] of [[.5, .5], [.2, .5], [.8, .5], [.5, .2], [.5, .8]]) {
      for (const p of parts) {
        const x = Math.floor(p.l + (p.r - p.l) * fx), y = Math.floor(p.t + (p.b - p.t) * fy), hit = at(x, y);
        if (reaches(el, hit)) return { x, y };
        cover ||= hit;
      }
    }
    return fail(`${describe(el)} is covered by ${cover ? describe(cover) : 'something else'}, which would get the click instead.`);
  };

  // Scrolls to the element and tells where it is. For the mouse it also waits a moment for an
  // element that is disabled, covered or still moving.
  const locate = async (ref, sel, mode) => {
    const end = performance.now() + 1000;
    for (;;) {
      const { el, error } = find(ref, sel);
      if (error) return fail(error);
      let spot;
      if (mode === 'any') el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
      else spot = pointOn(el, mode === 'hover');
      if (spot?.error) {
        if (performance.now() > end) return spot;
        await sleep(60);
        continue;
      }
      const r = boxOf(el), [ox, oy] = offsetOf(el);
      const label = el.getAttribute('aria-label') || (tagOf(el) === 'SELECT' ? '' : el.innerText) || el.getAttribute('placeholder') || el.getAttribute('name') || el.tagName.toLowerCase();
      return {
        ok: true,
        x: spot ? spot.x : Math.round(r.left + ox + r.width / 2),
        y: spot ? spot.y : Math.round(r.top + oy + r.height / 2),
        rx: Math.round(r.left + ox), ry: Math.round(r.top + oy), rw: Math.round(r.width), rh: Math.round(r.height),
        label: clean(label).slice(0, 36),
      };
    }
  };

  const pointInView = (x, y) => x >= 0 && y >= 0 && x < innerWidth && y < innerHeight ? { ok: true }
    : fail(`The point ${x}, ${y} is outside the visible page, which is ${innerWidth}x${innerHeight}. Scroll first.`);

  // Where to pick up and drop something. Both places have to be in view at the same time.
  const dragPoints = async (from, to) => {
    const end = performance.now() + 1000;
    for (;;) {
      const a = from.x === null ? find(from.ref, from.sel) : { spot: pointInView(from.x, from.y) };
      const b = to.x === null ? find(to.ref, to.sel) : { spot: pointInView(to.x, to.y) };
      const wrong = a.error || b.error || a.spot?.error || b.spot?.error;
      if (wrong) return fail(wrong);
      a.el?.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
      b.el?.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
      const p = a.el ? pointOn(a.el, false, true) : { x: from.x, y: from.y };
      const q = b.el ? pointOn(b.el, true, true) : { x: to.x, y: to.y };
      if (!p.error && !q.error) {
        const label = a.el ? clean(a.el.getAttribute('aria-label') || a.el.innerText).slice(0, 36) : '';
        const r = a.el ? boxOf(a.el) : { left: p.x, top: p.y, width: 0, height: 0 }, [ox, oy] = a.el ? offsetOf(a.el) : [0, 0];
        return { ok: true, x: p.x, y: p.y, tx: q.x, ty: q.y, rx: r.left + ox, ry: r.top + oy, rw: r.width, rh: r.height, label };
      }
      if (performance.now() > end) return fail((p.error || q.error) + ' For a drag both places have to be in view at the same time.');
      await sleep(60);
    }
  };
  // Notes whether the page takes what is dropped on it. Without `start` it tells the answer.
  const dropWatch = start => {
    if (!start) return window.__edgeyDrop;
    window.__edgeyDrop = false;
    addEventListener('drop', () => { window.__edgeyDrop = true; }, { capture: true, once: true });
    return true;
  };

  // Notes whether the page opens a menu of its own for a right click. Without `start` it tells:
  // false if the page left the click to the browser.
  const menuWatch = start => {
    if (!start) return !window.__edgeyMenu || window.__edgeyMenu.defaultPrevented;
    window.__edgeyMenu = null;
    addEventListener('contextmenu', e => { window.__edgeyMenu = e; }, { capture: true, once: true });
    return true;
  };

  const PLAIN = ['text', 'search', 'email', 'url', 'tel', 'password'];
  // Gives the element the keyboard, with the caret after its text.
  const focus = (ref, sel, typing) => {
    if (!ref && !sel) {
      const a = activeElement();
      return !a || a === document.body || a === document.documentElement
        ? { ok: true, note: 'No field had the keyboard focus, so the page itself got the keys. Pass a ref or selector to choose a field.' } : { ok: true };
    }
    const { el, error } = find(ref, sel);
    if (error) return fail(error);
    if (isOff(el)) return fail(`${describe(el)} is disabled.`);
    if (typing && el.readOnly) return fail(`${describe(el)} is read-only.`);
    if (activeElement() === el) return { ok: true };
    el.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
    el.focus({ preventScroll: true });
    const now = activeElement();
    if (!now || !(holds(el, now) || el.control === now)) return fail(`${describe(el)} can't take the keyboard focus.`);
    if (now.isContentEditable) {
      const sel = now.ownerDocument.getSelection();
      sel.selectAllChildren(now);
      sel.collapseToEnd();
    } else if (PLAIN.includes(now.type) || tagOf(now) === 'TEXTAREA') {
      try { now.setSelectionRange(now.value.length, now.value.length); } catch {}
    }
    return { ok: true };
  };

  // Sets a field's value. With `typed`, short text appears letter by letter, as if someone typed it.
  const fill = async (ref, sel, value, typed) => {
    const { el, error } = find(ref, sel);
    if (error) return fail(error);
    const tag = tagOf(el), input = tag === 'INPUT';
    if (tag === 'SELECT') return fail(`${describe(el)} is a dropdown. Use the select action.`);
    if (input && ['checkbox', 'radio', 'button', 'submit', 'reset', 'image'].includes(el.type)) return fail(`${describe(el)} is a ${el.type}. Use the click action.`);
    if (input && ['file', 'hidden'].includes(el.type)) return fail(`A ${el.type} field can't be filled.`);
    if (!input && tag !== 'TEXTAREA' && !el.isContentEditable) return fail(`${describe(el)} is not a text field.`);
    if (isOff(el)) return fail(`${describe(el)} is disabled.`);
    if (el.readOnly) return fail(`${describe(el)} is read-only.`);
    el.scrollIntoView({ block: 'center', behavior: 'instant' });
    el.focus();
    const view = el.ownerDocument.defaultView;
    const setter = Object.getOwnPropertyDescriptor((input ? view.HTMLInputElement : view.HTMLTextAreaElement).prototype, 'value').set;
    const field = input || tag === 'TEXTAREA', doc = el.ownerDocument;
    // Dates and the like take no text, and long text takes an editor too long.
    const editable = (!input || PLAIN.includes(el.type) || el.type === 'number') && value.length <= 2000;
    const set = v => {
      if (editable && activeElement() === el) {
        let heard = false;
        view.addEventListener('input', () => { heard = true; }, { capture: true, once: true });
        if (field) el.select(); else doc.getSelection().selectAllChildren(el);
        // Old, but it is what gives the page the events of someone who types.
        doc.execCommand(v ? 'insertText' : 'delete', false, v);
        if (heard) return;
      }
      if (field) setter.call(el, v); else el.innerText = v;
      el.dispatchEvent(new Event('input', { bubbles: true }));
    };
    // Half a number or date is not a value, so only plain text is typed.
    const plain = tag === 'TEXTAREA' || (input && PLAIN.includes(el.type));
    if (typed && plain && value.length > 1 && value.length <= 80) {
      // Goes by the clock, not by the number of ticks: a covered window gets very few of those.
      const total = Math.min(value.length * 25, 600), start = performance.now();
      let done = 0, spent = 0;
      while (el.isConnected && (spent = performance.now() - start) < total) {
        const n = Math.floor(spent / total * value.length);
        if (n > done) set(value.slice(0, done = n));
        await sleep(20);
      }
      if (!el.isConnected) return fail('The page replaced the field while it was being filled. Run snapshot again.');
    }
    set(value);
    el.dispatchEvent(new Event('change', { bubbles: true }));
    if (input && !plain && value && !el.value) return fail(`The ${el.type} field didn't accept "${cut(value, 40)}".` + (el.type === 'date' ? ' Use YYYY-MM-DD.' : ''));
    // Pages and length limits may change what was filled in.
    return field && el.type !== 'password' && el.value !== value.replace(/\r\n?/g, '\n') ? { ok: true, value: cut(el.value, 80) } : { ok: true };
  };

  // The arrow key chooses the option, so that the page gets real events. This first moves the
  // choice to just before it. With `pressed` it makes sure that the key did its work.
  const select = (ref, sel, target, pressed) => {
    const { el, error } = find(ref, sel);
    if (error) return fail(error);
    if (tagOf(el) !== 'SELECT') return fail(`${describe(el)} is not a dropdown.`);
    if (isOff(el)) return fail(`${describe(el)} is disabled.`);
    const opt = [...el.options].find(o => o.value === target || o.text.trim() === target);
    if (!opt) return fail('Option not found: ' + target);
    if (opt.disabled) return fail(`The option "${target}" is disabled.`);
    if (pressed && opt.selected) return { ok: true, value: opt.value };
    if (!pressed && !el.multiple && el.size < 2) {
      el.focus();
      const off = o => o.disabled || o.parentElement.disabled || getComputedStyle(o).display === 'none';
      if (activeElement() === el && getComputedStyle(el).appearance !== 'base-select' && !off(opt)) {
        el.selectedIndex = [...el.options].slice(0, opt.index).findLastIndex(o => !off(o));
        return { ok: true, press: true };
      }
    }
    el.selectedIndex = opt.index;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return { ok: true, value: opt.value };
  };

  // Scrolls what is at the target, or the nearest thing around it that scrolls.
  const scroll = (ref, sel, x, y, dx, dy) => {
    let el = null;
    if (ref || sel) {
      const found = find(ref, sel);
      if (found.error) return fail(found.error);
      el = found.el;
    } else if (x !== null && y !== null) {
      const ok = pointInView(x, y);
      if (!ok.ok) return ok;
      el = at(x, y);
    }
    const longer = e => (dy && e.scrollHeight > e.clientHeight + 1) || (dx && e.scrollWidth > e.clientWidth + 1);
    const scrolls = e => {
      const s = getComputedStyle(e), yes = /auto|scroll|overlay/;
      return (dy && e.scrollHeight > e.clientHeight + 1 && yes.test(s.overflowY)) || (dx && e.scrollWidth > e.clientWidth + 1 && yes.test(s.overflowX));
    };
    const around = e => {
      for (; e; e = up(e)) {
        const doc = e.ownerDocument, root = doc.scrollingElement || doc.documentElement;
        if (e === doc.documentElement || e === root) { if (longer(root)) return root; continue; }
        // The page scrolls for the body, unless <html> has its own setting.
        if (e === doc.body && getComputedStyle(doc.documentElement).overflowY === 'visible') continue;
        if (scrolls(e)) return e;
      }
      return null;
    };
    const page = document.scrollingElement || document.documentElement;
    // Many apps scroll a panel and not the page.
    const box = (el ? around(el) : longer(page) ? page : around(at(innerWidth / 2, innerHeight / 2))) || page;
    if (box !== page) box.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
    const before = [box.scrollLeft, box.scrollTop];
    box.scrollBy({ left: dx, top: dy, behavior: 'instant' });
    const moved = box.scrollLeft !== before[0] || box.scrollTop !== before[1];
    const res = { ok: true, scrolled: box === page ? 'page' : describe(box), x: Math.round(box.scrollLeft), y: Math.round(box.scrollTop), moved };
    if (!moved) res.note = longer(box) ? 'It is already at the end.' : 'There is nothing to scroll here.';
    return res;
  };

  const roleOf = el => {
    const r = clean(el.getAttribute('role')).toLowerCase();
    if (r) return r;
    const tag = tagOf(el);
    if (tag === 'A' && el.hasAttribute('href')) return 'link';
    if (tag === 'BUTTON') return 'button';
    if (tag === 'SUMMARY') return 'summary';
    if (tag === 'TEXTAREA') return 'textbox';
    if (tag === 'SELECT') return el.multiple ? 'listbox' : 'combobox';
    if (tag === 'INPUT') {
      const t = el.type;
      if (['submit', 'button', 'reset', 'image'].includes(t)) return 'button';
      return { checkbox: t, radio: t, file: t, color: t, hidden: '', range: 'slider', number: 'spinbutton' }[t] ?? 'textbox';
    }
    if (el.isContentEditable && !el.parentElement?.isContentEditable) return 'textbox';
    return /^H[1-6]$/.test(tag) ? 'heading' : '';
  };
  // Their name says all of their text.
  const NAMED = new Set(['link', 'button', 'summary', 'textbox', 'checkbox', 'radio', 'combobox', 'listbox', 'tab', 'menuitem', 'switch', 'option', 'slider', 'spinbutton', 'file', 'color', 'menuitemcheckbox', 'menuitemradio', 'treeitem', 'searchbox']);

  // Also the text that web components put in from elsewhere, which innerText leaves out.
  const drawnText = n => n.nodeType === 3 ? n.data
    : n.nodeType !== 1 || SKIP.has(tagOf(n)) || tagOf(n) === 'SVG' ? '' : [...kids(n)].map(drawnText).join(' ');
  const nameOf = el => {
    const root = el.getRootNode();
    const byId = clean(el.getAttribute('aria-labelledby')).split(' ').map(id => id && root.getElementById?.(id)?.innerText).join(' ');
    const picture = () => [...el.querySelectorAll('img[alt],svg title,[aria-label],[title]')].map(p => p.getAttribute('alt') || p.getAttribute('aria-label') || p.getAttribute('title') || p.textContent).join(' ');
    const field = ['INPUT', 'TEXTAREA', 'SELECT'].includes(tagOf(el));
    const button = field && roleOf(el) === 'button' ? el.value || el.getAttribute('alt') : '';
    for (const text of [
      el.getAttribute('aria-label'), byId, [...(el.labels || [])].map(l => l.innerText).join(' '), el.getAttribute('placeholder'),
      el.getAttribute('title'), el.getAttribute('alt'), button, field ? '' : el.innerText, field ? '' : drawnText(el), field ? '' : picture(),
    ]) if (clean(text)) return cut(clean(text), 120);
    return '';
  };

  const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'HEAD', 'META', 'LINK']);
  const isOurs = el => (el.getAttribute('id') || '').startsWith('__edgey-');
  const ownText = el => tagOf(el) === 'DETAILS' && !el.open ? ''
    : clean([...kids(el)].filter(n => n.nodeType === 3).map(n => n.data).join(' '));

  // Whether any of the element is on screen, also inside boxes that scroll.
  const inView = el => {
    const r = boxOf(el), [ox, oy] = offsetOf(el);
    let l = Math.max(r.left + ox, 0), t = Math.max(r.top + oy, 0), rt = Math.min(r.right + ox, innerWidth), b = Math.min(r.bottom + oy, innerHeight);
    for (let e = el; e && l < rt && t < b; e = up(e)) {
      const s = getComputedStyle(e);
      if (s.position === 'fixed') break;
      if (e === el || (s.overflowX === 'visible' && s.overflowY === 'visible') || ['HTML', 'BODY'].includes(tagOf(e))) continue;
      const q = e.getBoundingClientRect(), [x, y] = offsetOf(e);
      l = Math.max(l, q.left + x); t = Math.max(t, q.top + y); rt = Math.min(rt, q.right + x); b = Math.min(b, q.bottom + y);
    }
    return l < rt && t < b;
  };

  // Goes through what can be used on the page, in reading order. `each` gets every item with its
  // element and whether it is something to use.
  const walkPage = (root, onlyControls, each) => {
    const focused = activeElement();
    const add = (item, el, control = true) => each(item, el, control);
    // `told`: an item already gives this text. `within`: part of something clickable.
    const visit = (el, level, told, within, pointer) => {
      const tag = tagOf(el);
      if (SKIP.has(tag) || isOurs(el)) return;
      const style = getComputedStyle(el);
      if (style.display === 'none') return;
      const role = roleOf(el), visible = shown(el), hand = style.cursor === 'pointer';
      const seen = visible && (r => r.width > 1 && r.height > 1)(boxOf(el));
      if (isFrame(el)) {
        const r = el.getBoundingClientRect(), doc = inside(el);
        if (!seen || r.width < 20 || r.height < 20) return;
        const [ox, oy] = offsetOf(el), item = { level, role: 'frame', name: nameOf(el) || el.name || '', href: cut(el.src || '', 160) };
        if (!doc?.body) item.area = `x ${Math.round(r.left + ox)}, y ${Math.round(r.top + oy)}, ${Math.round(r.width)}x${Math.round(r.height)}`;
        add(item, el);
        if (doc?.body) visit(doc.body, level + 1, false, false, false);
        return;
      }
      let use = NAMED.has(role) || (el.hasAttribute('tabindex') && el.getAttribute('tabindex') !== '-1');
      let kind = role || el.tagName.toLowerCase();
      if (!use && !within && !['HTML', 'BODY'].includes(tag) && ((hand && !pointer) || el.hasAttribute('onclick'))) {
        // A label only matters if the control it belongs to can't be seen.
        const control = tag === 'LABEL' && el.control;
        use = !control || !shown(control) || !(r => r.width > 1 && r.height > 1)(control.getBoundingClientRect());
        kind = tag === 'LABEL' ? 'label' : 'clickable';
      }
      const clear = use && !el.checkVisibility({ opacityProperty: true });
      if (use && seen && !(clear && style.pointerEvents === 'none')) {
        const item = { level, role: kind, name: nameOf(el) };
        if (['INPUT', 'TEXTAREA', 'SELECT'].includes(tag)) {
          const t = el.type;
          if (['date', 'time', 'datetime-local', 'month', 'week'].includes(t)) item.type = t;
          if (t === 'password') item.value = el.value ? '***' : '';
          else if (tag === 'SELECT') item.value = cut([...el.selectedOptions].map(o => o.text.trim()).join(', '), 80);
          else if (!['checkbox', 'radio'].includes(t) && kind !== 'button') item.value = cut(el.value || '', 80);
          if (t === 'checkbox' || t === 'radio') item.checked = el.checked;
          if (el.readOnly) item.readonly = true;
        } else if (el.isContentEditable && role === 'textbox') {
          // Without a label its name already is its text.
          const text = cut(clean(el.innerText), 80);
          if (text !== cut(item.name, 80)) item.value = text;
        } else if (el.hasAttribute('aria-checked')) item.checked = el.getAttribute('aria-checked') === 'true';
        if (tag === 'SUMMARY' && el.parentElement?.tagName === 'DETAILS') item.expanded = el.parentElement.open;
        else if (el.hasAttribute('aria-expanded')) item.expanded = el.getAttribute('aria-expanded') === 'true';
        if (el.getAttribute('aria-selected') === 'true') item.selected = true;
        if (isOff(el)) item.disabled = true;
        if (focused === el) item.focused = true;
        if (clear) item.transparent = true;
        if (tag === 'A' && el.href) item.href = cut(String(el.href), 160);
        add(item, el);
        if (NAMED.has(role)) told = within = true;
        else if (kind === 'clickable' || kind === 'label') told ||= !item.name.endsWith('…');
      } else if (!onlyControls && visible && !told) {
        if (role === 'heading') {
          const name = cut(clean(el.innerText), 200);
          if (name) add({ level, role: /^H[1-6]$/.test(tag) ? tag.toLowerCase() : role, name }, el, false);
          told = true;
        } else {
          const own = ownText(el);
          if (own) {
            const all = tag === 'SLOT' || el.shadowRoot ? '' : clean(el.innerText);
            const whole = !!all && all.length <= 300;
            add({ level, role: 'text', name: cut(whole ? all : own, 300) }, el, false);
            told = whole;
          }
        }
      }
      if (['SELECT', 'TEXTAREA', 'SVG'].includes(tag)) return;
      for (const n of kids(el)) if (n.nodeType === 1) visit(n, level, told, within, hand);
    };
    visit(root, 0, false, false, false);
  };
  const rootOf = within => within ? lookUp(within) : { el: document.documentElement };
  const about = m => ({ ok: true, title: document.title || '', url: location.href || '', next: m.next });

  // Lists the page and gives each thing to use a ref. `start` is how many items to leave out.
  const snapshot = ({ controls, within, onScreen, start, base }) => {
    const { el: root, error } = rootOf(within);
    if (error) return fail(error);
    const m = memory(base), items = [];
    let n = 0, more = false;
    m.last = [];
    walkPage(root, controls, (item, el, control) => {
      if ((onScreen && !inView(el)) || n++ < start) return;
      if (items.length >= 1500) { more = true; return; }
      if (control) m.last.push(item.ref = refOf(m, el));
      items.push(item);
    });
    return { ...about(m), items, more, start };
  };

  // Finds what has this text or role. Things to use come before plain text.
  const search = ({ text, role, within, limit, base }) => {
    const { el: root, error } = rootOf(within);
    if (error) return fail(error);
    const m = memory(base), want = clean(text).toLowerCase(), kind = clean(role).toLowerCase(), hits = [];
    walkPage(root, false, (item, el, control) => {
      if (kind && item.role !== kind && !(kind === 'heading' && /^h[1-6]$/.test(item.role))) return;
      const field = ['INPUT', 'TEXTAREA', 'SELECT'].includes(tagOf(el));
      const texts = [item.name, item.value, el.getAttribute('placeholder'), el.getAttribute('title'), field || !control ? '' : cut(el.innerText || '', 1000)].map(t => clean(t).toLowerCase());
      if (want && !texts.some(t => t.includes(want))) return;
      hits.push({ item, el, rank: (control ? 0 : 2) + (want && !texts.includes(want) ? 1 : 0) });
    });
    const items = hits.map((h, i) => ({ ...h, i })).sort((a, b) => a.rank - b.rank || a.i - b.i).slice(0, limit).map(({ item, el }) => {
      if (!inView(el)) item.off = true;
      return { ...item, level: 0, ref: refOf(m, el) };
    });
    m.last = items.map(i => i.ref);
    return { ...about(m), items, total: hits.length };
  };

  // Waits until one of the conditions is met. Within a condition everything has to be true.
  const waitFor = (list, ms) => new Promise(resolve => {
    const pageText = () => {
      const all = doc => (doc.body?.innerText || '') + [...doc.querySelectorAll('iframe,frame')].map(f => { const d = inside(f); return d && shown(f) ? '\n' + all(d) : ''; }).join('');
      return all(document);
    };
    const ready = c => {
      if (c.url && !location.href.includes(c.url)) return false;
      if (c.selector) {
        const els = [...document.querySelectorAll(c.selector)];
        const seen = els.filter(e => shown(e) && sized(boxOf(e)));
        const ok = { visible: () => seen.length > 0, hidden: () => !seen.length, enabled: () => seen.some(e => !isOff(e) && e.getAttribute('aria-disabled') !== 'true') };
        if (!(c.state ? ok[c.state]() : els.length)) return false;
      }
      if (c.text || c.text_gone) {
        const now = pageText(), flat = clean(now), has = t => now.includes(t) || flat.includes(clean(t));
        if ((c.text && !has(c.text)) || (c.text_gone && has(c.text_gone))) return false;
      }
      return true;
    };
    let last = 0;
    const look = () => {
      last = performance.now();
      const met = list.find(ready);
      if (met) finish({ ok: true, matched: met.index });
      return !!met;
    };
    const finish = res => { observer.disconnect(); clearInterval(often); clearTimeout(end); resolve(res); };
    const observer = new MutationObserver(() => { if (performance.now() - last > 100) look(); });
    let often, end;
    for (const c of list) {
      try { if (c.selector) document.querySelector(c.selector); } catch { return resolve({ ok: false, bad_selector: true, error: 'Not a valid CSS selector: ' + c.selector }); }
    }
    if (look()) return;
    observer.observe(document, { childList: true, subtree: true, characterData: true });
    often = setInterval(look, 150);
    end = setTimeout(() => finish({ ok: false }), ms);
  });

  // What an action left behind: the element that has the keyboard now, if that changed.
  const settled = async () => {
    await sleep(0);
    const m = memory(), el = activeElement(), on = el && el !== document.body && el !== document.documentElement ? describe(el) : '';
    const changed = on !== (m.focused || '');
    m.focused = on;
    return { focused: changed && on ? on : null };
  };

  // The readable text of the page as Markdown.
  const markdown = max => {
    // Marks in the text: 1 indents, 2 stands for code, 3 is a line break that does not add up.
    const pre = [];
    const words = s => clean(s.replace(/\u0003/g, ' '));
    const trim = s => s.replace(/^[\s\u0003]+|[\s\u0003]+$/g, '');
    const APART = new Set(['P', 'UL', 'OL', 'TABLE', 'SECTION', 'ARTICLE', 'BLOCKQUOTE', 'FIGURE', 'DL', 'FORM']);
    const nameless = el => clean(el.getAttribute('aria-label') || [...el.querySelectorAll('img[alt]')].map(i => i.alt).join(' '));
    const walk = (n, depth) => {
      if (n.nodeType === 3) return n.data.replace(/\s+/g, ' ');
      if (n.nodeType !== 1) return '';
      const tag = tagOf(n);
      if (SKIP.has(tag) || ['SVG', 'NAV', 'FOOTER', 'ASIDE', 'INPUT', 'VIDEO', 'AUDIO', 'OBJECT'].includes(tag) || isOurs(n) || !shown(n)) return '';
      if (isFrame(n)) {
        const doc = inside(n), r = n.getBoundingClientRect();
        if (doc?.body) return '\u0003' + walk(doc.body, 0) + '\u0003';
        return r.width >= 100 && r.height >= 50 && n.src ? `\u0003[Frame from another site: ${clean(n.title) || n.src.split('/')[2] || 'untitled'}](${n.src})\u0003` : '';
      }
      const style = getComputedStyle(n);
      // Text that is only there for screen readers.
      if (style.position === 'absolute' && (r => r.width <= 1 && r.height <= 1)(n.getBoundingClientRect()) && style.overflow !== 'visible') return '';
      const each = d => {
        const list = tag === 'DETAILS' && !n.open ? [...n.children].filter(c => c.tagName === 'SUMMARY') : [...kids(n)];
        return list.map(c => walk(c, d)).join('');
      };
      if (/^H[1-6]$/.test(tag)) { const t = words(each(depth)); return t ? '\n\n' + '#'.repeat(+tag[1]) + ' ' + t + '\n\n' : ''; }
      if (tag === 'BR') return '\n';
      if (tag === 'HR') return '\n\n---\n\n';
      if (tag === 'PRE') { pre.push('```\n' + n.innerText.replace(/\s+$/, '') + '\n```'); return `\n\n\u0002${pre.length - 1}\u0002\n\n`; }
      if (tag === 'CODE') { pre.push('`' + clean(n.innerText) + '`'); return `\u0002${pre.length - 1}\u0002`; }
      if (tag === 'SELECT') return ' ' + clean([...n.selectedOptions].map(o => o.text).join(', ')) + ' ';
      if (tag === 'TEXTAREA') return ' ' + n.value + ' ';
      if (tag === 'LI') {
        const t = trim(each(depth + 1)).replace(/[ \n\u0003]*[\n\u0003][ \n\u0003]*/g, '\u0003');
        const at = n.parentElement?.tagName === 'OL' ? [...n.parentElement.children].filter(c => c.tagName === 'LI').indexOf(n) + (n.parentElement.start || 1) + '. ' : '- ';
        return t ? '\u0003' + '\u0001'.repeat(depth) + at + t + '\u0003' : '';
      }
      if (tag === 'TR') {
        const cells = [...n.children].map(c => trim(walk(c, depth))).filter(Boolean);
        return '\u0003' + (cells.length > 1 && !cells.some(c => /[\n\u0003]/.test(c)) ? `| ${cells.join(' | ')} |` : cells.join('\u0003')) + '\u0003';
      }
      if (tag === 'A' && n.href) {
        const inner = each(depth), t = words(inner.replace(/(^|[\n\u0003])\s*(#+|-) /g, ' ')) || nameless(n);
        if (!t) return '';
        const link = /^javascript:/i.test(n.href) ? t : `[${t}](${n.href})`;
        return /^inline/.test(style.display) ? (style.display === 'inline' ? link : ` ${link} `) : `\u0003${link}\u0003`;
      }
      const inner = each(depth);
      if (!trim(inner)) return inner && ' ';
      if ((tag === 'UL' || tag === 'OL') && depth) return '\u0003' + inner + '\u0003';
      if (APART.has(tag)) return '\n\n' + inner + '\n\n';
      if (['inline', 'contents', 'ruby'].includes(style.display)) return inner;
      return /^inline/.test(style.display) ? ` ${inner} ` : '\u0003' + inner + '\u0003';
    };
    const tidy = s => trim(s.replace(/[ \t\u00a0]+/g, ' ').replace(/[ \n\u0003]*[\n\u0003][ \n\u0003]*/g, gap => (gap.match(/\n/g) || []).length > 1 ? '\n\n' : '\n'));
    const mains = [...document.querySelectorAll('main,[role="main"]')].filter(shown), articles = [...document.querySelectorAll('article')].filter(shown);
    const root = mains[0] || (articles.length === 1 ? articles[0] : document.body);
    const body = tidy(root ? walk(root, 0) : '') || tidy(document.body ? walk(document.body, 0) : '');
    const md = `# ${document.title || ''}\nURL: ${location.href}\n\n${body}`.replace(/\u0001/g, '  ').replace(/\u0002(\d+)\u0002/g, (_, i) => pre[i]).trim();
    return md.length > max ? md.slice(0, max) + '\n\n... (truncated)' : md;
  };

  // Draws the refs of the last snapshot on the page, or takes them away.
  const annotate = show => {
    document.getElementById('__edgey-som-overlay')?.remove();
    if (!show) return true;
    const box = document.createElement('div');
    box.id = '__edgey-som-overlay';
    box.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483647;';
    for (const id of window.__edgeyRefs?.last || []) {
      const { el } = find(id, '');
      if (!el) continue;
      const r = boxOf(el), [ox, oy] = offsetOf(el), top = r.top + oy, left = r.left + ox;
      if (r.width < 2 || r.height < 2 || top + r.height < 0 || top > innerHeight) continue;
      const badge = document.createElement('div');
      badge.textContent = '@' + id;
      badge.style.cssText = `position:fixed;left:${Math.max(0, left)}px;top:${Math.max(0, top)}px;padding:1px 4px;background:#0f172a;color:#f8fafc;border:1px solid #cbd5e1;border-radius:3px;font:600 10px/12px monospace;`;
      box.appendChild(badge);
    }
    document.documentElement.appendChild(box);
    return true;
  };

  // The page's full size, if it has frames from other sites out of view: those only draw in view.
  const tallPage = () => {
    const out = [...document.querySelectorAll('iframe')].some(f => {
      const r = f.getBoundingClientRect();
      return !inside(f) && r.width > 20 && r.height > 20 && (r.bottom > innerHeight || r.top < 0);
    });
    if (!out) return null;
    const el = document.scrollingElement || document.documentElement;
    return { w: innerWidth, h: Math.min(Math.max(el.scrollHeight, innerHeight), 16000), x: scrollX, y: scrollY };
  };

  // The part of the page to take a picture of, counted from the top of the page.
  const pictureArea = (target, region, full) => {
    const page = document.scrollingElement || document.documentElement;
    let r = { left: 0, top: 0, width: innerWidth, height: innerHeight };
    if (target) {
      const { el, error } = lookUp(target);
      if (error) return fail(error);
      if (!shown(el) || !sized(boxOf(el))) return fail(`${describe(el)} is hidden or has no size.`);
      const fits = (b => b.left >= 0 && b.top >= 0 && b.right <= innerWidth && b.bottom <= innerHeight)(boxOf(el));
      if (!fits || !inView(el)) el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
      const b = boxOf(el), [ox, oy] = offsetOf(el);
      r = { left: b.left + ox, top: b.top + oy, width: b.width, height: b.height };
    } else if (region) {
      const l = Math.max(region.x, 0), t = Math.max(region.y, 0);
      r = { left: l, top: t, width: Math.min(region.x + region.width, innerWidth) - l, height: Math.min(region.y + region.height, innerHeight) - t };
      if (r.width < 1 || r.height < 1) return fail(`The region is outside the visible page, which is ${innerWidth}x${innerHeight}.`);
    } else if (full) {
      r = { left: -scrollX, top: -scrollY, width: page.scrollWidth, height: Math.min(page.scrollHeight, 16000) };
    }
    const beyond = r.left < 0 || r.top < 0 || r.left + r.width > innerWidth || r.top + r.height > innerHeight;
    return { ok: true, x: Math.max(r.left + scrollX, 0), y: Math.max(r.top + scrollY, 0), width: Math.min(r.width, 16000), height: Math.min(r.height, 16000), beyond, view: { x: Math.round(r.left), y: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height) } };
  };

  // A copy of any value that survives as JSON. `safe` is for logged values: small, and without
  // running the page's code.
  const plain = (value, safe) => {
    let left = safe ? 200 : 50000;
    const path = [];
    const go = v => {
      if (typeof v === 'string') return safe ? cut(v, 500) : v;
      if (v === null || v === undefined || typeof v === 'boolean') return v;
      if (typeof v === 'number') return Number.isFinite(v) ? v : String(v);
      if (typeof v === 'bigint') return v + 'n';
      if (typeof v === 'symbol') return String(v);
      if (typeof v === 'function') return `[function ${v.name || 'anonymous'}]`;
      if (path.includes(v)) return '[circular]';
      if (left-- <= 0 || path.length > (safe ? 4 : 20)) return '…';
      try { if (v.window === v) return '[window]'; } catch { return '[window of another site]'; }
      path.push(v);
      try {
        if (typeof v.nodeType === 'number' && typeof v.nodeName === 'string') return v.nodeType === 1 ? cut(v.outerHTML, 300) : v.nodeType === 9 ? `[document ${v.URL}]` : `[${v.nodeName} ${cut(clean(v.data), 200)}]`;
        const kind = Object.prototype.toString.call(v).slice(8, -1);
        if (kind === 'Error' || v instanceof Error) return String(v.stack || v);
        if (kind === 'RegExp') return String(v);
        if (kind === 'Promise') return '[promise]';
        if (kind === 'Map') return [...v].map(([k, x]) => [go(k), go(x)]);
        if (kind === 'Set') return [...v].map(go);
        if (Array.isArray(v) || ArrayBuffer.isView(v) || (typeof v.length === 'number' && typeof v.item === 'function')) return Array.from(safe ? Array.prototype.slice.call(v, 0, 100) : v, go);
        if (kind === 'Date' || (!safe && typeof v.toJSON === 'function')) return go(v.toJSON());
        const keys = Object.keys(v), out = {};
        if (!keys.length && kind !== 'Object') return `[${kind}]`;
        for (const k of keys) {
          const d = safe && Object.getOwnPropertyDescriptor(v, k);
          out[k] = d && d.get ? '(getter)' : go(v[k]);
        }
        return out;
      } finally {
        path.pop();
      }
    };
    return go(value);
  };

  return { locate, pointInView, dragPoints, dropWatch, menuWatch, focus, fill, select, scroll, snapshot, search, waitFor, settled, markdown, annotate, tallPage, pictureArea, plain };
})()
