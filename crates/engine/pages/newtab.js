'use strict';

// manul://newtab (v0.1.8): per-theme presentation of Favorites and Recent sites,
// one keyboard model, an in-page context menu and an ambient background layer.
// Spec: docs/v0.1.8-spec.md sections 3-7. Layout and loops live in CSS; this file
// builds the DOM, owns focus and handles the (rAF-throttled) gallery tilt.

const html = document.documentElement;
const apps = byId('apps');
const dots = byId('dots');
const emptyEl = byId('ntpEmpty');
const ambientEl = byId('ambient');
const ctx = byId('ctx');
const noticeEl = byId('ntpToast');
const reduced = matchMedia('(prefers-reduced-motion: reduce)');

const ICONS = {
  pin: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 17v5M8 3h8l-1 6 3 4H6l3-4z"/></svg>',
  heart: '<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M12 7c-2.5-3.5-8.5-2.2-8.5 2 0 3.5 4.4 6.2 8.5 9.5 4.1-3.3 8.5-6 8.5-9.5 0-4.2-6-5.5-8.5-2z"/></svg>',
  x: '<svg width="10" height="10" viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round"/></svg>',
  open: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/></svg>',
  hide: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M3 3l18 18M10.6 10.6a2 2 0 0 0 2.8 2.8M9.4 5.2A9.6 9.6 0 0 1 12 5c5 0 9 5 9 7 0 .9-.7 2.2-1.9 3.5M6.2 6.6C4.2 8 3 10.2 3 12c0 2 4 7 9 7 1.6 0 3.1-.5 4.4-1.2"/></svg>',
  prev: '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 6l-6 6 6 6"/></svg>',
  next: '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 6l6 6-6 6"/></svg>',
};

// Ambient layers per theme (children of .ntp-ambient). Old-School keeps its still desktop.
const AMBIENT = {
  manul: '<i class="amb1"></i><i class="amb2"></i>',
  glass: '<i class="amb1"></i><i class="amb2"></i><i class="amb3"></i>',
  kawaii: '<i class="amb1"></i><i class="amb2"></i><i class="amb3"></i><i class="amb4"></i>',
  scifi: '<i class="amb1"><i class="blip b1"></i><i class="blip b2"></i><i class="blip b3"></i></i><i class="hud"></i>',
  cottage: '<i class="cloud c1"></i><i class="cloud c2"></i><i class="cloud c3"></i><i class="fly f1"></i><i class="fly f2"></i><i class="fly f3"></i><i class="fly f4"></i><i class="fly f5"></i><i class="fly f6"></i><i class="meadow"></i>',
  retro: '',
};
// Row pitch (tile + gap) per theme, used to fit pages of up to 7 in the window.
const PITCH = { glass: 92, kawaii: 92, scifi: 94, cottage: 92 };

const BURST_MS = 25000;
const UNDO_MS = 5000;

let sites = [];
let lastJson = '';
let focusIdx = 0;
let center = 0;
let pageSize = 7;
let rows = 6;
let narrow = false;
let layout = 'row';
let theme = 'manul';
let loading = 0;
let busy = false;
let menu = null;
let noticeTimer;
let blinkTimer;
let lastWheel = -Infinity;
let wantHost = null;

const motionOn = () => html.dataset.motion !== 'off' && !reduced.matches;
const themeKey = () => html.dataset.theme || 'manul';
const layoutOf = (key) => (key === 'manul' ? 'gallery' : key === 'retro' ? 'desktop' : 'row');

function fitPageSize() {
  const pitch = PITCH[theme] || 88;
  const width = Math.min(680, innerWidth - 24);
  return Math.max(3, Math.min(7, Math.floor((width + 14) / pitch)));
}
function fitRows() {
  return Math.max(3, Math.min(6, Math.floor((innerHeight - 50) / 74)));
}

function siteColor(hostname) {
  const hue = [...hostname].reduce((hash, char) => (31 * hash + char.codePointAt(0)) >>> 0, 0) % 360;
  return `hsl(${hue} 42% 36%)`;
}

const nameOf = (site) => site.title || site.host;
const openSite = (site, newTab) => run(() => request('navigate', { url: site.url, new_tab: newTab }));

/* ---------- ambient */
function buildAmbient() {
  ambientEl.innerHTML = AMBIENT[theme] ?? '';
}

/* ---------- announcements (role=status), also the Undo toast */
function notice(message, onUndo) {
  noticeEl.replaceChildren();
  const text = document.createElement('span');
  text.textContent = message;
  noticeEl.append(text);
  if (onUndo) {
    const undo = document.createElement('button');
    undo.type = 'button';
    undo.textContent = 'Undo';
    undo.addEventListener('click', () => {
      noticeEl.classList.remove('on');
      clearTimeout(noticeTimer);
      onUndo();
    });
    noticeEl.append(undo);
  }
  noticeEl.classList.add('on');
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => noticeEl.classList.remove('on'), onUndo ? UNDO_MS : 2600);
}

/* ---------- DOM */
function siteEl(site, index) {
  const name = nameOf(site);
  const label = `${name}, ${site.host}${site.pinned ? ', Favorite' : ''}`;
  const el = document.createElement('div');
  el.className = `site${site.pinned ? ' fav' : ''}`;
  el.setAttribute('role', 'listitem');
  el.dataset.i = index;
  el.innerHTML = `
    <a class="app" tabindex="-1" aria-label="${esc(label)}">
      <span class="tile">${site.pinned ? `<span class="pin" aria-hidden="true">${theme === 'kawaii' ? ICONS.heart : ICONS.pin}</span>` : ''}<span class="badge" aria-hidden="true"></span><span class="fx" aria-hidden="true"></span></span>
      <span class="nm">${esc(name)}</span><span class="host">${esc(site.host)}</span>
    </a>
    <button class="hide" type="button" tabindex="-1" title="Hide site" aria-label="Hide ${esc(site.host)}">${ICONS.x}</button>`;
  const link = el.querySelector('a');
  link.href = site.url;
  if (layout !== 'gallery') link.title = name;
  const icon = el.querySelector('.badge');
  icon.dataset.faviconHost = site.host;
  icon.style.background = siteColor(site.host);
  icon.style.color = '#fff';
  // The letter matches the label the user sees ("Rust Forum" -> R).
  icon.textContent = (name.match(/[\p{L}\p{N}]/u)?.[0] || badge(site.host).letter).toUpperCase();
  if (site.icon?.startsWith('data:image/png;base64,')) {
    const image = new Image();
    image.className = 'favicon';
    image.alt = '';
    image.src = site.icon;
    delete icon.dataset.faviconHost;
    image.decode().then(() => {
      icon.classList.add('large-icon');
      icon.style.background = '';
      icon.replaceChildren(image);
    }, () => {
      icon.dataset.faviconHost = site.host;
      run(() => applyFavicons(el));
    });
  }
  return el;
}

function renderSites() {
  finishGalleryDrag(false);
  closeMenu(false);
  theme = themeKey();
  layout = layoutOf(theme);
  pageSize = fitPageSize();
  rows = fitRows();
  narrow = innerWidth < 520;
  const n = sites.length;
  const keepScroll = apps.querySelector('.track')?.scrollLeft ?? 0;
  focusIdx = Math.max(0, Math.min(focusIdx, n - 1));
  center = Math.max(0, Math.min(center, n - 1));
  apps.replaceChildren();
  dots.replaceChildren();
  apps.hidden = n === 0;
  emptyEl.hidden = n > 0;
  dots.hidden = true;
  apps.dataset.layout = layout;
  delete apps.dataset.mode;
  delete apps.dataset.more;
  if (n) {
    if (layout === 'row') renderRow();
    else if (layout === 'gallery') renderGallery();
    else renderDesktop();
  }
  restoreScroll(keepScroll);
  syncTabStops();
  run(() => applyFavicons(apps));
}

/* ---------- scroll strip (v0.1.10): Row themes and the Old-School desktop scroll
   sideways with scroll-snap; edge fades and arrows show only while more sites
   are off-screen. Smooth scrolling is CSS (off with the motion switches). */
function renderStrip(kind) {
  const track = document.createElement('div');
  track.className = 'track';
  const strip = document.createElement('div');
  strip.className = kind === 'row' ? 'page' : 'desk';
  sites.forEach((site, i) => strip.append(siteEl(site, i)));
  track.append(strip);
  apps.append(track);
  apps.insertAdjacentHTML('beforeend', `<button class="s-arrow prev" type="button" tabindex="-1" aria-label="Scroll sites left">${ICONS.prev}</button><button class="s-arrow next" type="button" tabindex="-1" aria-label="Scroll sites right">${ICONS.next}</button>`);
  track.addEventListener('scroll', () => {
    if (edgeFrame) return;
    edgeFrame = requestAnimationFrame(() => { edgeFrame = 0; syncEdges(); });
  }, { passive: true });
  syncEdges();
}

let edgeFrame = 0;
function syncEdges() {
  const track = apps.querySelector('.track');
  if (!track) return;
  const max = track.scrollWidth - track.clientWidth;
  const start = track.scrollLeft > 2;
  const end = track.scrollLeft < max - 2;
  const more = start && end ? 'both' : start ? 'start' : end ? 'end' : 'none';
  if (apps.dataset.more !== more) apps.dataset.more = more;
}

function restoreScroll(left) {
  const track = apps.querySelector('.track');
  if (!track) return;
  track.style.scrollBehavior = 'auto';
  track.scrollLeft = left;
  track.style.scrollBehavior = '';
  syncEdges();
}

function scrollStrip(direction) {
  const track = apps.querySelector('.track');
  if (track) track.scrollBy({ left: direction * Math.max(160, track.clientWidth * 0.8) });
}

function renderRow() {
  renderStrip('row');
}

function renderGallery() {
  const arc = sites.length <= 3;
  apps.dataset.mode = arc ? 'arc' : 'carousel';
  const stage = document.createElement('div');
  stage.className = 'gallery-stage';
  sites.forEach((site, i) => stage.append(siteEl(site, i)));
  if (!arc) {
    apps.insertAdjacentHTML('beforeend', `<button class="g-arrow prev" type="button" tabindex="-1" aria-label="Previous site">${ICONS.prev}</button><button class="g-arrow next" type="button" tabindex="-1" aria-label="Next site">${ICONS.next}</button>`);
  }
  apps.append(stage);
  if (!arc) {
    apps.insertAdjacentHTML('beforeend', '<div class="g-caption" aria-hidden="true"><b></b><span></span></div>');
    sites.forEach((site, i) => {
      const dot = document.createElement('button');
      dot.type = 'button';
      dot.setAttribute('aria-label', nameOf(site));
      dot.addEventListener('click', () => setCenter(i));
      dots.append(dot);
    });
    dots.hidden = false;
  }
  placeGallery(false);
}

function renderDesktop() {
  apps.style.setProperty('--rows', rows);
  renderStrip('desktop');
}

/* ---------- gallery geometry (spec 4.1; names stay flat) */
function galleryGeometry() {
  return {
    reach: narrow ? 1 : 3,
    side: narrow ? 118 : 150,
    step: narrow ? 60 : 86,
  };
}

// dragSteps shifts the coverflow fractionally while the pointer drags it
// (0 for every settled placement). Integer offsets keep the exact settled
// transforms; fractional ones interpolate centre-to-neighbour distances,
// opacity and rotation so the tiles follow the pointer without jumps.
function placeGallery(animate = true, dragSteps = 0) {
  const n = sites.length;
  const arc = n <= 3;
  const spacing = narrow ? Math.max(120, Math.min(176, (innerWidth - 152) / Math.max(1, n - 1))) : 176;
  const { reach, side, step } = galleryGeometry();
  const opacities = [1, 0.8, 0.55, 0.3, 0];
  for (const el of apps.querySelectorAll('.site')) {
    const i = Number(el.dataset.i);
    const tile = el.querySelector('.tile');
    if (!animate) { el.style.transition = 'none'; tile.style.transition = 'none'; }
    if (arc) {
      const d = i - (n - 1) / 2;
      el.style.transform = `translateX(${d * spacing}px)`;
      tile.style.opacity = 1;
      tile.style.setProperty('--ry', `${-d * 12}deg`);
    } else {
      const d = i - center - dragSteps;
      const a = Math.abs(d);
      const s = Math.sign(d);
      const visible = a <= reach;
      const reachX = a <= 1 ? a * side : side + (a - 1) * step;
      el.style.transform = `translateX(${s * reachX}px) translateZ(${-a * 90}px)`;
      // Opacity sits on the tile: on a preserve-3d parent it would flatten the scene.
      const clamped = Math.min(a, opacities.length - 1);
      const lo = Math.floor(clamped);
      const hi = Math.min(lo + 1, opacities.length - 1);
      tile.style.opacity = opacities[lo] + (opacities[hi] - opacities[lo]) * (clamped - lo);
      el.style.pointerEvents = visible ? '' : 'none';
      el.style.zIndex = Math.round(10 - a);
      el.classList.toggle('center', Math.round(d) === 0);
      tile.style.setProperty('--ry', `${(a <= 1 ? -d * 38 : -s * 38).toFixed(2)}deg`);
    }
    if (!animate) requestAnimationFrame(() => { el.style.transition = ''; tile.style.transition = ''; });
  }
  if (!arc) {
    apps.querySelector('.g-arrow.prev').disabled = center === 0;
    apps.querySelector('.g-arrow.next').disabled = center === n - 1;
    [...dots.children].forEach((dot, i) => dot.setAttribute('aria-current', i === center));
  }
  caption(arc ? focusIdx : Math.max(0, Math.min(n - 1, Math.round(center + dragSteps))));
}

function caption(index) {
  const cap = apps.querySelector('.g-caption');
  const site = sites[index];
  if (!cap || !site) return;
  cap.querySelector('b').textContent = nameOf(site);
  cap.querySelector('span').textContent = site.host + (site.pinned ? ' · Favorite' : '');
}

function setCenter(index) {
  center = focusIdx = Math.max(0, Math.min(sites.length - 1, index));
  placeGallery();
  syncTabStops();
}

/* ---------- focus model (spec 3.2): one tab stop, roving */
const anchors = () => [...apps.querySelectorAll('.site .app')];
function syncTabStops() {
  anchors().forEach((a, i) => { a.tabIndex = i === focusIdx ? 0 : -1; });
}

function focusSite(index) {
  if (!sites.length) return;
  focusIdx = Math.max(0, Math.min(index, sites.length - 1));
  if (layout !== 'gallery') {
    apps.querySelectorAll('.site')[focusIdx]?.scrollIntoView({ inline: 'nearest', block: 'nearest' });
  } else if (layout === 'gallery' && sites.length > 3 && center !== focusIdx) {
    center = focusIdx;
    placeGallery();
  }
  syncTabStops();
  anchors()[focusIdx]?.focus({ preventScroll: true });
}

function targetFor(key) {
  const n = sites.length;
  const grid = layout === 'desktop';
  switch (key) {
    case 'ArrowRight':
      if (!grid) return focusIdx + 1;
      return Math.floor((n - 1) / rows) > Math.floor(focusIdx / rows) ? Math.min(focusIdx + rows, n - 1) : null;
    case 'ArrowLeft':
      if (!grid) return focusIdx - 1;
      return focusIdx >= rows ? focusIdx - rows : null;
    case 'ArrowDown': return grid ? focusIdx + 1 : null;
    case 'ArrowUp': return grid ? focusIdx - 1 : null;
    case 'Home': return 0;
    case 'End': return n - 1;
    case 'PageDown': return focusIdx + (layout === 'row' ? pageSize : 7);
    case 'PageUp': return focusIdx - (layout === 'row' ? pageSize : 7);
    default: return null;
  }
}

apps.addEventListener('keydown', (event) => {
  const app = event.target.closest?.('.app');
  if (!app || !sites.length) return;
  const site = sites[focusIdx];
  if (event.key === 'Enter') {
    event.preventDefault();
    openSite(site, event.ctrlKey || event.shiftKey || event.metaKey);
    return;
  }
  if (event.key === 'Delete') { event.preventDefault(); run(() => hideSite(focusIdx)); return; }
  if (event.key === 'ContextMenu' || (event.key === 'F10' && event.shiftKey)) {
    event.preventDefault();
    const rect = app.querySelector('.tile').getBoundingClientRect();
    openMenu(focusIdx, rect.left + rect.width / 2, rect.bottom);
    return;
  }
  const target = targetFor(event.key);
  if (target === null) return;
  event.preventDefault();
  const n = sites.length;
  // Page keys at either end stay put rather than jumping to the far side.
  if ((event.key === 'PageDown' && target >= n && layout === 'row') || (event.key === 'PageUp' && target < 0 && layout === 'row')) return;
  focusSite(Math.max(0, Math.min(n - 1, target)));
});

apps.addEventListener('focusin', (event) => {
  const el = event.target.closest?.('.site');
  if (!el) return;
  focusIdx = Number(el.dataset.i);
  syncTabStops();
  // Keyboard focus recenters the gallery; a mouse press must not (it would turn the click into "open").
  if (layout === 'gallery' && sites.length > 3 && event.target.matches(':focus-visible') && center !== focusIdx) {
    center = focusIdx;
    placeGallery();
  }
  if (layout === 'gallery') caption(sites.length > 3 ? center : focusIdx);
  if (theme === 'retro') {
    apps.querySelectorAll('.site.blink').forEach((other) => other.classList.remove('blink'));
    el.classList.add('blink');
    clearTimeout(blinkTimer);
    blinkTimer = setTimeout(() => el.classList.remove('blink'), 5000);
  }
});

/* ---------- pointer */
apps.addEventListener('click', (event) => {
  const el = event.target.closest('.site');
  if (!el) return;
  const index = Number(el.dataset.i);
  const site = sites[index];
  if (event.target.closest('.hide')) {
    event.preventDefault();
    run(() => hideSite(index));
    return;
  }
  if (event.target.closest('.g-arrow')) return;
  if (layout === 'gallery' && sites.length > 3 && index !== center) {
    event.preventDefault();
    setCenter(index);
    return;
  }
  focusIdx = index;
  syncTabStops();
  navigate(event, site.url);
});
apps.addEventListener('auxclick', (event) => {
  const el = event.target.closest('.site');
  if (el) navigate(event, sites[Number(el.dataset.i)].url);
});
apps.addEventListener('contextmenu', (event) => {
  const el = event.target.closest('.site');
  if (!el) return;
  event.preventDefault();
  focusIdx = Number(el.dataset.i);
  syncTabStops();
  openMenu(focusIdx, event.clientX, event.clientY);
});
apps.addEventListener('click', (event) => {
  const arrow = event.target.closest('.g-arrow');
  if (arrow) setCenter(center + (arrow.classList.contains('next') ? 1 : -1));
  const strip = event.target.closest('.s-arrow');
  if (strip) scrollStrip(strip.classList.contains('next') ? 1 : -1);
});

apps.addEventListener('wheel', (event) => {
  if (event.ctrlKey) return;
  const movement = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.deltaY;
  if (!movement) return;
  const gallery = layout === 'gallery' && sites.length > 3;
  const track = apps.querySelector('.track');
  const strip = Boolean(track) && track.scrollWidth > track.clientWidth + 2;
  if (!gallery && !strip) return;
  event.preventDefault();
  if (strip) {
    // A vertical wheel turn scrolls the strip sideways.
    track.scrollBy({ left: movement });
    return;
  }
  const now = performance.now();
  if (now - lastWheel < 300) return;
  lastWheel = now;
  setCenter(center + Math.sign(movement));
}, { passive: false });

/* ---------- coverflow mouse drag (Manul Dark gallery only) ----------
   Press-and-drag follows the pointer fractionally; releasing settles via
   setCenter(), the same path arrows, dots, wheel and keys already use.
   Capture is taken only past the click threshold, so a plain click keeps
   its original target and behaviour. After a real drag the following click
   is swallowed by the capture-phase guard below (cleared on the next
   pointerdown or after 500 ms). Decision logic lives in newtab-drag.js. */
const NTAB_DRAG = (typeof window !== 'undefined' && window.NtabDrag) || null;
const dragClickGuard = NTAB_DRAG ? NTAB_DRAG.createClickGuard() : null;
let galleryDrag = null;
let suppressTimer;
const galleryDraggable = () => Boolean(NTAB_DRAG && layout === 'gallery' && sites.length > 3);

function finishGalleryDrag(commit = true, velocityX = 0) {
  const drag = galleryDrag;
  if (!drag) return;
  galleryDrag = null;
  apps.classList.remove('dragging');
  if (drag.captured) {
    try { apps.releasePointerCapture(drag.pointerId); } catch { /* already released */ }
  }
  if (!drag.active) return;
  for (const el of apps.querySelectorAll('.site, .tile')) el.style.transition = '';
  if (!commit) {
    placeGallery(motionOn());
    return;
  }
  if (dragClickGuard) {
    dragClickGuard.arm();
    clearTimeout(suppressTimer);
    suppressTimer = setTimeout(() => dragClickGuard.clear(), 500);
  }
  const { side, step } = galleryGeometry();
  const target = NTAB_DRAG.targetIndexForDrag({
    center: drag.center,
    count: sites.length,
    dx: drag.lastX - drag.startX,
    velocityX,
    firstStep: side,
    step,
  });
  setCenter(target);
}

apps.addEventListener('pointerdown', (event) => {
  if (dragClickGuard) {
    dragClickGuard.clear();
    clearTimeout(suppressTimer);
  }
  if (!galleryDraggable() || galleryDrag) return;
  if (!event.isPrimary || event.button !== 0) return;
  if (event.target.closest?.('.hide, .g-arrow, .s-arrow, button')) return;
  galleryDrag = {
    pointerId: event.pointerId,
    startX: event.clientX,
    startY: event.clientY,
    lastX: event.clientX,
    center,
    captured: false,
    active: false,
    samples: [{ x: event.clientX, t: performance.now() }],
  };
});

apps.addEventListener('pointermove', (event) => {
  const drag = galleryDrag;
  if (!drag || !galleryDraggable() || event.pointerId !== drag.pointerId) return;
  const now = performance.now();
  drag.lastX = event.clientX;
  drag.samples.push({ x: event.clientX, t: now });
  drag.samples = drag.samples.filter((s) => now - s.t <= 300);
  const dx = event.clientX - drag.startX;
  const dy = event.clientY - drag.startY;
  if (!drag.active) {
    if (!NTAB_DRAG.dragExceedsThreshold(dx, dy)) return;
    drag.active = true;
    try {
      apps.setPointerCapture(event.pointerId);
      drag.captured = true;
    } catch { /* pointer is already gone; moves still arrive while over apps */ }
    apps.classList.add('dragging');
    apps.querySelectorAll('.site').forEach(resetTilt);
    event.preventDefault();
  }
  const offset = NTAB_DRAG.resistedDragOffset(dx, drag.center, sites.length);
  placeGallery(false, offset / galleryGeometry().side);
});

apps.addEventListener('pointerup', (event) => {
  const drag = galleryDrag;
  if (!drag || event.pointerId !== drag.pointerId) return;
  if (!drag.active) { galleryDrag = null; return; }
  finishGalleryDrag(true, NTAB_DRAG.dragVelocity(drag.samples));
});
apps.addEventListener('pointercancel', (event) => {
  if (galleryDrag && event.pointerId === galleryDrag.pointerId) finishGalleryDrag(true, 0);
});
apps.addEventListener('lostpointercapture', (event) => {
  if (galleryDrag?.active && event.pointerId === galleryDrag.pointerId) finishGalleryDrag(true, 0);
});
addEventListener('blur', () => { if (galleryDrag) finishGalleryDrag(true, 0); });
apps.addEventListener('dragstart', (event) => {
  if (galleryDraggable()) event.preventDefault();
});
document.addEventListener('click', (event) => {
  if (!dragClickGuard?.armed || !apps.contains(event.target)) return;
  dragClickGuard.consume();
  clearTimeout(suppressTimer);
  event.preventDefault();
  event.stopPropagation();
}, true);

// Pointer-following tilt (D18): Manul Dark only, max 8 deg, rAF-throttled, only with motion on.
let tiltFrame = 0;
let tiltLast = null;
function resetTilt(el) {
  const tile = el?.querySelector('.tile');
  if (!tile) return;
  tile.style.setProperty('--tx', '0deg');
  tile.style.setProperty('--ty', '0deg');
  tile.style.setProperty('--sx', '0%');
}
apps.addEventListener('pointermove', (event) => {
  if (galleryDrag || layout !== 'gallery' || !motionOn()) return;
  const el = event.target.closest('.site');
  if (!el) return;
  tiltLast = { el, x: event.clientX, y: event.clientY };
  if (tiltFrame) return;
  tiltFrame = requestAnimationFrame(() => {
    tiltFrame = 0;
    if (!tiltLast || !motionOn()) return;
    const tile = tiltLast.el.querySelector('.tile');
    const rect = tile.getBoundingClientRect();
    const nx = Math.max(-0.5, Math.min(0.5, (tiltLast.x - rect.left) / rect.width - 0.5));
    const ny = Math.max(-0.5, Math.min(0.5, (tiltLast.y - rect.top) / rect.height - 0.5));
    tile.style.setProperty('--ty', `${(nx * 16).toFixed(2)}deg`);
    tile.style.setProperty('--tx', `${(-ny * 16).toFixed(2)}deg`);
    tile.style.setProperty('--sx', `${(nx * 60).toFixed(1)}%`);
  });
});
apps.addEventListener('pointerover', (event) => {
  if (layout !== 'gallery') return;
  const el = event.target.closest('.site');
  if (!el) return;
  el.classList.add('hot');
  caption(Number(el.dataset.i));
});
apps.addEventListener('pointerout', (event) => {
  if (layout !== 'gallery') return;
  const el = event.target.closest('.site');
  if (!el || el.contains(event.relatedTarget)) return;
  el.classList.remove('hot');
  tiltLast = null;
  resetTilt(el);
  caption(sites.length > 3 ? center : focusIdx);
});
document.addEventListener('manul-motion', () => apps.querySelectorAll('.site').forEach(resetTilt));

/* ---------- context menu (spec 3.3) */
function openMenu(index, x, y) {
  const site = sites[index];
  if (!site) return;
  closeMenu(false);
  ctx.setAttribute('aria-label', nameOf(site));
  ctx.innerHTML = `
    <button role="menuitem" type="button" data-act="open">${ICONS.open}Open in new tab</button>
    <button role="menuitem" type="button" data-act="pin">${theme === 'kawaii' ? ICONS.heart : ICONS.pin}${site.pinned ? 'Unpin from Favorites' : 'Pin to Favorites'}</button>
    <hr role="separator">
    <button role="menuitem" type="button" data-act="hide">${ICONS.hide}Hide from new tab</button>`;
  ctx.hidden = false;
  ctx.style.left = `${Math.max(4, Math.min(x, innerWidth - ctx.offsetWidth - 4))}px`;
  ctx.style.top = `${Math.max(4, Math.min(y, innerHeight - ctx.offsetHeight - 4))}px`;
  menu = { index, site, items: [...ctx.querySelectorAll('button')] };
  menu.items[0].focus();
}

function closeMenu(refocus) {
  if (!menu) return;
  const { index } = menu;
  menu = null;
  ctx.hidden = true;
  if (refocus) { focusIdx = index; syncTabStops(); anchors()[index]?.focus({ preventScroll: true }); }
}

ctx.addEventListener('keydown', (event) => {
  if (!menu) return;
  const { items } = menu;
  const at = items.indexOf(document.activeElement);
  if (event.key === 'ArrowDown') items[(at + 1) % items.length].focus();
  else if (event.key === 'ArrowUp') items[(at + items.length - 1) % items.length].focus();
  else if (event.key === 'Home') items[0].focus();
  else if (event.key === 'End') items.at(-1).focus();
  else if (event.key === 'Escape' || event.key === 'Tab') closeMenu(true);
  else return;
  event.preventDefault();
});
ctx.addEventListener('click', (event) => {
  const button = event.target.closest('button');
  if (!button || !menu) return;
  const { index, site } = menu;
  closeMenu(true);
  if (button.dataset.act === 'open') openSite(site, true);
  else if (button.dataset.act === 'pin') run(() => togglePin(site));
  else if (button.dataset.act === 'hide') run(() => hideSite(index));
});
document.addEventListener('pointerdown', (event) => {
  if (menu && !event.target.closest('#ctx')) closeMenu(true);
}, true);
addEventListener('blur', () => closeMenu(false));

/* ---------- favorites, hide, undo */
async function togglePin(site) {
  wantHost = site.host;
  try {
    await request(site.pinned ? 'newtab.unpin' : 'newtab.pin', { host: site.host });
  } catch (error) {
    wantHost = null;
    throw error;
  }
  await loadSites();
  notice(site.pinned ? `Unpinned ${nameOf(site)}` : `Pinned ${nameOf(site)} to Favorites`);
}

async function hideSite(index) {
  const site = sites[index];
  if (!site || busy) return;
  busy = true;
  const hadFocus = apps.contains(document.activeElement);
  try {
    await request('newtab.hide', { host: site.host });
    const app = apps.querySelectorAll('.site .app')[index];
    if (app && motionOn()) {
      await app.animate(
        [{ opacity: 1, transform: 'scale(1)' }, { opacity: 0, transform: 'scale(.9)' }],
        { duration: 160, easing: 'ease-out' },
      ).finished.catch(() => {});
    }
    focusIdx = Math.max(0, Math.min(index, sites.length - 2));
    center = Math.min(center, focusIdx);
    await loadSites({ refocus: hadFocus });
    notice(`Hidden ${site.host}`, () => run(async () => {
      wantHost = site.host;
      try {
        await request('newtab.unhide', { host: site.host });
      } catch (error) {
        wantHost = null;
        throw error;
      }
      await loadSites();
    }));
  } finally {
    busy = false;
  }
}

/* ---------- data */
async function loadSites({ refocus = false } = {}) {
  const version = ++loading;
  const data = await request('newtab.sites');
  if (version !== loading) return;
  const json = JSON.stringify(data);
  // wantHost (a pin or Undo in flight) is consumed by whichever load renders: the app's own change
  // notice can start a second load that supersedes the one the action began.
  const want = wantHost;
  wantHost = null;
  const hadFocus = refocus || Boolean(want) || apps.contains(document.activeElement);
  if (want) {
    const at = data.findIndex((site) => site.host === want);
    if (at >= 0) { focusIdx = at; center = at; }
  }
  if (json === lastJson && !want) return;
  lastJson = json;
  sites = data;
  renderSites();
  if (hadFocus && sites.length) focusSite(focusIdx);
}

function reflow() {
  syncEdges();
  if (fitPageSize() === pageSize && fitRows() === rows && (innerWidth < 520) === narrow) return;
  const hadFocus = apps.contains(document.activeElement);
  renderSites();
  if (hadFocus && sites.length) focusSite(focusIdx);
}
addEventListener('resize', reflow);

document.addEventListener('manul-theme', () => {
  theme = themeKey();
  buildAmbient();
  const hadFocus = apps.contains(document.activeElement);
  lastJson = '';
  renderSites();
  if (hadFocus && sites.length) focusSite(focusIdx);
});

listeners.add(() => { if (!busy && document.visibilityState === 'visible') return loadSites(); });
document.addEventListener('visibilitychange', () => {
  if (!busy && document.visibilityState === 'visible') run(loadSites);
});

/* ---------- active burst (D20): loops run for 25 s after the page opens or gets input, then pause */
let lastInput = performance.now();
let idleTimer;
function armIdle(delay) {
  clearTimeout(idleTimer);
  idleTimer = setTimeout(() => {
    const quiet = performance.now() - lastInput;
    if (quiet >= BURST_MS) html.setAttribute('data-idle', '');
    else armIdle(BURST_MS - quiet);
  }, delay);
}
function wake() {
  lastInput = performance.now();
  if (html.hasAttribute('data-idle')) {
    html.removeAttribute('data-idle');
    armIdle(BURST_MS);
  }
}
for (const type of ['pointermove', 'pointerdown', 'keydown', 'wheel', 'focusin']) {
  addEventListener(type, wake, { passive: true, capture: true });
}
document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible') wake(); });
armIdle(BURST_MS);

theme = themeKey();
buildAmbient();
run(loadSites);
