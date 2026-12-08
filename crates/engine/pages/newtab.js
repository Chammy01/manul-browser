'use strict';

// Up to 7 tiles per page; fewer when the window is too narrow for 7 (80px each).
const fitPageSize = () => Math.max(3, Math.min(7, Math.floor((innerWidth - 24 + 8) / 80)));
let pageSize = fitPageSize();
const track = byId('sites');
const dots = byId('dots');
const reduced = matchMedia('(prefers-reduced-motion: reduce)');
let sites = [];
let activePage = 0;
let lastWheel = -Infinity;
let loading = 0;
let hiding = false;

function setPage(index) {
  const pages = [...track.children];
  if (index < 0 || index >= pages.length) return;
  activePage = index;
  track.style.transform = `translateX(-${index * 100}%)`;
  pages.forEach((page, i) => { page.inert = i !== index; });
  [...dots.children].forEach((dot, i) => dot.setAttribute('aria-current', i === index));
}

function siteColor(hostname) {
  const hue = [...hostname].reduce((hash, char) => (31 * hash + char.codePointAt(0)) >>> 0, 0) % 360;
  return `hsl(${hue} 42% 36%)`;
}

async function hideSite(site, tile) {
  if (hiding) return;
  hiding = true;
  const hadFocus = tile.contains(document.activeElement);
  try {
    await request('newtab.hide', { host: site.host });
    if (!reduced.matches) {
      await tile.animate(
        [{ opacity: 1, transform: 'scale(1)' }, { opacity: 0, transform: 'scale(.9)' }],
        { duration: 200, fill: 'forwards', easing: 'ease-out' },
      ).finished;
    }
    await loadSites();
    if (hadFocus) track.children[activePage]?.querySelector('a')?.focus();
  } finally {
    hiding = false;
  }
}

function renderSites() {
  track.replaceChildren();
  dots.replaceChildren();
  byId('ntpEmpty').hidden = sites.length > 0;
  byId('sitesView').hidden = sites.length === 0;
  dots.hidden = sites.length <= pageSize;
  for (let start = 0; start < sites.length; start += pageSize) {
    const page = document.createElement('div');
    page.className = 'sites-page';
    for (const site of sites.slice(start, start + pageSize)) {
      const name = site.title || site.host;
      const tile = document.createElement('div');
      tile.className = 'site';
      tile.innerHTML = `
        <a title="${esc(name)}">
          <span class="tile"><span class="badge" aria-hidden="true"></span></span>
          <span class="nm">${esc(name)}</span>
        </a>
        <button class="hide" type="button" title="Hide site" aria-label="Hide ${esc(site.host)}">
          <svg width="11" height="11" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M6 6l12 12M18 6 6 18" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round"/>
          </svg>
        </button>`;
      const link = tile.querySelector('a');
      link.href = site.url;
      for (const type of ['click', 'auxclick']) {
        link.addEventListener(type, (event) => navigate(event, site.url));
      }
      const icon = tile.querySelector('.badge');
      icon.dataset.faviconHost = site.host;
      icon.style.background = siteColor(site.host);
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
          run(() => applyFavicons(tile));
        });
      }
      tile.querySelector('button').addEventListener('click', () => run(() => hideSite(site, tile)));
      page.append(tile);
    }
    track.append(page);
    const dot = document.createElement('button');
    const index = start / pageSize;
    dot.type = 'button';
    dot.setAttribute('aria-label', `Page ${index + 1}`);
    dot.addEventListener('click', () => setPage(index));
    dots.append(dot);
  }
  activePage = Math.max(0, Math.min(activePage, track.children.length - 1));
  setPage(activePage);
  run(() => applyFavicons(track));
}

async function loadSites() {
  const version = ++loading;
  const data = await request('newtab.sites');
  if (version !== loading) return;
  sites = data;
  renderSites();
}

addEventListener('resize', () => {
  const next = fitPageSize();
  if (next === pageSize) return;
  const first = activePage * pageSize;
  pageSize = next;
  renderSites();
  setPage(Math.floor(first / pageSize));
});

byId('sitesView').addEventListener('wheel', (event) => {
  if (sites.length <= pageSize || event.ctrlKey) return;
  const movement = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.deltaY;
  if (!movement) return;
  event.preventDefault();
  const now = performance.now();
  if (now - lastWheel < 350) return;
  lastWheel = now;
  setPage(activePage + Math.sign(movement));
}, { passive: false });

listeners.add(() => { if (!hiding && document.visibilityState === 'visible') return loadSites(); });
document.addEventListener('visibilitychange', () => {
  if (!hiding && document.visibilityState === 'visible') run(loadSites);
});
run(loadSites);
