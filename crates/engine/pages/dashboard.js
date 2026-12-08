'use strict';

const reduced = matchMedia('(prefers-reduced-motion: reduce)');
const number = new Intl.NumberFormat();
const captions = {
  today: ['Today, since midnight', 'Per hour, today', 'the same hours yesterday'],
  week: ['Last 7 days', 'Per day, last 7 days', 'the prior 7 days'],
  month: ['Last 30 days', 'Per day, last 30 days', 'the prior 30 days'],
  all: ['All time', 'Per month', ''],
};
const rangeButtons = [...byId('seg').querySelectorAll('[data-range]')];
const tallyFigures = [...document.querySelectorAll('[data-k]')];
const rolls = new Map();
let selectedRange = 'today';
let summaryVersion = 0;

function roll(element, target) {
  cancelAnimationFrame(rolls.get(element));
  const from = Number(element.dataset.value || 0);
  function show(value) {
    element.dataset.value = value;
    element.textContent = number.format(value);
  }
  if (reduced.matches || from === target) {
    show(target);
    return;
  }
  const start = performance.now();
  function frame(now) {
    const progress = Math.min(1, (now - start) / 520);
    show(Math.round(target + (from - target) * (1 - progress) ** 4));
    if (progress < 1) rolls.set(element, requestAnimationFrame(frame));
    else rolls.delete(element);
  }
  rolls.set(element, requestAnimationFrame(frame));
}

function renderTally({ tally, previous }, comparison) {
  for (const value of tallyFigures) {
    const key = value.dataset.k;
    const delta = document.querySelector(`[data-d="${key}"]`);
    roll(value, tally[key]);
    const change = tally[key] - (previous?.[key] ?? 0);
    delta.classList.toggle('up', key === 'blocked' && previous !== null && change > 0);
    delta.textContent = previous === null ? 'All time' : change === 0
      ? `No change vs ${comparison}`
      : `${change > 0 ? '+' : '−'}${number.format(Math.abs(change))} vs ${comparison}`;
  }
}

function renderChart(series, range, offset) {
  const plot = byId('plot');
  const axis = byId('axis');
  plot.replaceChildren();
  axis.replaceChildren();
  const max = series.reduce((peak, bucket) => Math.max(peak, bucket.blocked), 0);
  if (!max) {
    plot.innerHTML = '<p class="chart-empty">No blocked requests in this range yet</p>';
    return;
  }
  const formatting = range === 'today'
    ? { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }
    : range === 'all' ? { month: 'short', year: 'numeric' } : { month: 'short', day: 'numeric' };
  const period = new Intl.DateTimeFormat(undefined, { ...formatting, timeZone: 'UTC' });
  const date = (start) => period.format((start + offset) * 1000);
  const now = Date.now() / 1000;
  const current = series.findLastIndex(({ start }) => start <= now);
  const scale = Math.max(2, Math.ceil(max / 2) * 2);
  for (const height of [50, 100]) {
    const line = document.createElement('div');
    line.className = 'grid';
    line.setAttribute('aria-hidden', 'true');
    line.style.bottom = height + '%';
    const label = document.createElement('span');
    label.textContent = number.format(scale * height / 100);
    line.append(label);
    plot.append(line);
  }

  const tip = document.createElement('div');
  tip.className = 'tip';
  tip.hidden = true;
  tip.setAttribute('aria-hidden', 'true');
  for (const [index, bucket] of series.entries()) {
    const bar = document.createElement('button');
    const label = `${date(bucket.start)} · ${number.format(bucket.blocked)} blocked`;
    bar.type = 'button';
    bar.className = index === current ? 'bar now' : 'bar';
    bar.setAttribute('aria-label', label);
    bar.tabIndex = index === current ? 0 : -1;
    const fill = document.createElement('i');
    const target = bucket.blocked / scale * 100 + '%';
    // Bars grow from the baseline on every range change (the 520ms height
    // transition in dashboard.css); reduced motion sets them directly.
    fill.style.height = reduced.matches ? target : '0%';
    if (!reduced.matches) requestAnimationFrame(() => requestAnimationFrame(() => { fill.style.height = target; }));
    bar.append(fill);
    plot.append(bar);
    function showTip() {
      tip.textContent = label;
      tip.hidden = false;
      const inset = Math.min(tip.offsetWidth / 2, plot.clientWidth / 2);
      tip.style.left = Math.max(inset, Math.min(
        plot.clientWidth - inset, bar.offsetLeft + bar.offsetWidth / 2,
      )) + 'px';
      tip.style.top = Math.max(tip.offsetHeight, plot.clientHeight - fill.offsetHeight - 7) + 'px';
    }
    bar.addEventListener('pointerenter', showTip);
    bar.addEventListener('pointerleave', () => { if (document.activeElement !== bar) tip.hidden = true; });
    bar.addEventListener('focus', showTip);
    bar.addEventListener('blur', () => { tip.hidden = true; });
    bar.addEventListener('keydown', (event) => {
      const next = event.key === 'ArrowLeft' ? bar.previousElementSibling
        : event.key === 'ArrowRight' ? bar.nextElementSibling : null;
      if (!next?.matches('.bar')) return;
      event.preventDefault();
      plot.querySelector('.bar[tabindex="0"]').tabIndex = -1;
      next.tabIndex = 0;
      next.focus();
    });
  }
  plot.append(tip);
  const marks = Math.min(series.length, range === 'week' ? 7 : 5);
  for (let i = 0; i < marks; i++) {
    const label = document.createElement('span');
    const index = Math.round(i * (series.length - 1) / Math.max(1, marks - 1));
    label.textContent = date(series[index].start);
    axis.append(label);
  }
}

function renderDomains(domains) {
  const list = byId('domains');
  const previous = new Map([...list.querySelectorAll('[data-domain]')].map((row) => [
    row.dataset.domain, { row, top: row.getBoundingClientRect().top },
  ]));
  if (!domains.length) {
    list.innerHTML = '<li class="domain-empty">No blocked domains in this range yet</li>';
    return;
  }
  const max = domains[0].count;
  const rows = domains.map(({ domain, count }, index) => {
    const old = previous.get(domain);
    const row = old?.row || document.createElement('li');
    if (!old) {
      row.dataset.domain = domain;
      row.innerHTML = '<span class="rank" aria-hidden="true"></span><span class="dn"></span><span class="share" aria-hidden="true"><i></i></span><span class="cnt"></span>';
      row.querySelector('.dn').textContent = domain;
      row.querySelector('.dn').title = domain;
    }
    row.querySelector('.rank').textContent = index + 1;
    roll(row.querySelector('.cnt'), count);
    row.querySelector('.share i').style.width = count / max * 100 + '%';
    return row;
  });
  list.replaceChildren(...rows);
  for (const row of rows) {
    row.getAnimations().forEach((animation) => animation.cancel());
    if (reduced.matches) continue;
    const old = previous.get(row.dataset.domain);
    const transform = old ? `translateY(${old.top - row.getBoundingClientRect().top}px)`
      : 'translateY(6px)';
    row.animate([{ transform, opacity: old ? 1 : 0 }, { transform: 'none', opacity: 1 }],
      { duration: 480, easing: 'cubic-bezier(0.16, 1, 0.3, 1)' });
  }
}

function placeThumb() {
  const button = rangeButtons.find((item) => item.dataset.range === selectedRange);
  byId('segThumb').style.left = button.offsetLeft + 'px';
  byId('segThumb').style.width = button.offsetWidth + 'px';
}

async function loadSummary() {
  const version = ++summaryVersion;
  const range = selectedRange;
  const offset = -new Date().getTimezoneOffset() * 60;
  const data = await request('dashboard.summary', { range, utcOffset: offset });
  if (version !== summaryVersion) return;
  const [caption, chart, comparison] = captions[range];
  byId('rangeCaption').textContent = caption;
  byId('chartSub').textContent = chart;
  renderTally(data, comparison);
  renderChart(data.series, range, offset);
  renderDomains(data.domains);
}

function selectRange(button) {
  if (button.dataset.range === selectedRange) return;
  selectedRange = button.dataset.range;
  for (const item of rangeButtons) {
    item.setAttribute('aria-checked', item === button);
    item.tabIndex = item === button ? 0 : -1;
  }
  placeThumb();
  run(loadSummary);
}

for (const button of rangeButtons) button.addEventListener('click', () => selectRange(button));
byId('seg').addEventListener('keydown', (event) => {
  const index = rangeButtons.indexOf(event.target);
  const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
  if (index === -1 || !step) return;
  event.preventDefault();
  const next = rangeButtons[(index + step + rangeButtons.length) % rangeButtons.length];
  selectRange(next);
  next.focus();
});
addEventListener('resize', placeThumb);
document.fonts.ready.then(placeThumb);
placeThumb();

async function loadProtection() {
  const data = await request('dashboard.status');
  const exceptions = (count) => count ? `Off on ${count} ${count === 1 ? 'site' : 'sites'}` : 'All sites';
  const rows = [
    ['Shields', 'Ad and tracker blocking', exceptions(data.shieldsOff), data.shields, 'native'],
    ['HTTPS upgrade', 'Plain HTTP links are tried over HTTPS first', '', data.upgradeHttps, 'native'],
    ['Fingerprint protection', 'Canvas, audio and hardware values randomised per site and session', exceptions(data.fingerprintOff), data.fingerprint, 'Privacy'],
    ['Cookie auto-delete', 'Clears a site’s cookies and storage after its last tab closes', '', data.cookieAutodelete, data.cookieAutodelete ? 'Privacy' : 'Turn on in Privacy'],
    ['DNS over HTTPS', 'WebView2 follows the Windows DNS configuration', data.doh, null, 'Privacy'],
    ['WebRTC IP handling', 'Limits the network interfaces exposed to peers', data.webrtc, true, ''],
  ];
  byId('protection').innerHTML = rows.map(([label, description, metric, on, link]) => `
    <div class="row status-row">
      <div class="row-text"><span class="row-label">${label}</span><span class="row-desc">${description}</span></div>
      <div class="right">
        <span class="metric">${esc(metric)}</span>
        <span class="pill ${on === null ? 'neutral' : on ? 'on' : 'off'}">${on === null ? 'System' : on ? 'On' : 'Off'}</span>
        ${link === 'native' ? '<span class="native-link">Shields panel</span>' :
          link ? `<a class="link" href="/privacy">${link}<svg width="12" height="12" aria-hidden="true"><use href="#i-arrow"/></svg></a>` : ''}
      </div>
    </div>`).join('');
}

const memoryKeys = ['renderers', 'browser', 'gpu', 'other'];
const dot = document.querySelector('.live-dot');
let memoryTimer;
let sampling = false;

function renderMemory(memory) {
  const [amount, unit] = bytes(memory.total).split(' ');
  const suffix = document.createElement('small');
  suffix.textContent = unit;
  byId('memTotal').replaceChildren(amount, suffix);
  memoryKeys.forEach((key, index) => {
    byId('memBar').children[index].style.flexGrow = memory[key];
    byId('memLegend').querySelectorAll('.v')[index].textContent =
      number.format(Math.round(memory[key] / 1048576)) + ' MB';
  });
  byId('resLive').textContent = memory.live;
  byId('resSleeping').textContent = memory.suspended;
  byId('resDiscarded').textContent = memory.discarded;
  dot.classList.add('live');
  byId('memoryState').textContent = 'Live';
  if (!reduced.matches) {
    dot.classList.remove('tick');
    void dot.offsetWidth;
    dot.classList.add('tick');
  }
}

function renderHeaviest(rows) {
  const total = rows.reduce((sum, row) => sum + row.bytes, 0);
  const processes = rows.reduce((sum, row) => sum + row.processes, 0);
  const heaviest = rows.reduce((max, row) => Math.max(max, row.bytes), 0);
  byId('heaviestTotal').textContent =
    `${bytes(total)} · ${processes} ${processes === 1 ? 'process' : 'processes'}`;
  const container = byId('heaviestRows');
  container.innerHTML = rows.map((row, index) => heavyRow(row, index, heaviest)).join('');
  applyFavicons(container);
}

const heavyGlyphs = {
  shared: '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M10 14a5 5 0 0 0 7 0l3-3a5 5 0 0 0-7-7l-1 1"/><path d="M14 10a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l1-1"/></svg>',
  other: '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><rect x="4" y="4" width="16" height="16" rx="3"/><path d="M9 9h6v6H9z"/></svg>',
  private: '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M3 10q0-3 3-3h12q3 0 3 3c0 4-2 7-5 7-2 0-3-2-4-2s-2 2-4 2c-3 0-5-3-5-7z"/></svg>',
};

function heavyRow(row, index, heaviest) {
  const share = heaviest && row.bytes ? Math.max(2, Math.round((row.bytes / heaviest) * 100)) : 0;
  let icon;
  if (heavyGlyphs[row.kind]) {
    icon = `<span class="heavy-icon ${row.kind}">${heavyGlyphs[row.kind]}</span>`;
  } else {
    const badgeIcon = badge(row.host || row.label);
    icon = `<span class="heavy-icon" data-favicon-host="${esc(row.host)}" style="background: ${badgeIcon.background}; color: ${badgeIcon.color}">${esc(badgeIcon.letter)}</span>`;
  }
  const meta = row.kind === 'shared'
    ? `<ul class="heavy-tabs">${row.tabs.map(title => `<li>${esc(title)}</li>`).join('')}</ul>`
    : row.kind === 'other'
      ? '<span class="row-desc">Browser helpers, extensions and spare renderers</span>'
      : row.host ? `<span class="row-desc">${esc(row.host)}</span>` : '';
  const count = row.tab_ids.length;
  const action = row.this_page && count === 0
    ? '<span class="pill on">This page</span>'
    : row.sleeping
      ? '<span class="pill neutral">Sleeping</span>'
      : count
        ? `<button class="ghost-btn" type="button" data-sleep="${row.tab_ids.join(',')}">Sleep${count === 1 ? '' : ` ${count} tabs`}</button>`
        : '';
  return `
    <div class="heavy-row ${row.kind}">
      <span class="rank num">${row.bytes ? index + 1 : ''}</span>
      ${icon}
      <div class="row-text">
        <span class="row-label ${row.kind === 'shared' ? 'shared-label' : ''}">${row.kind === 'shared' ? heavyGlyphs.shared : ''}${esc(row.label)}</span>
        ${meta}
      </div>
      <div class="heavy-size">
        <span class="num">${row.bytes ? bytes(row.bytes) : '—'}</span>
        ${share ? `<span class="share"><i style="width: ${share}%"></i></span>` : ''}
      </div>
      <div class="heavy-action">${action}</div>
    </div>`;
}

byId('heaviestRows').addEventListener('click', event => {
  const button = event.target.closest('[data-sleep]');
  if (button) run(async () => {
    await request('dashboard.sleep', { tab_ids: button.dataset.sleep.split(',').map(Number) });
    await pollMemory();
  });
});

async function pollMemory() {
  if (sampling || document.visibilityState !== 'visible') return;
  sampling = true;
  try {
    const [memory, rows] = await Promise.all([request('dashboard.memory'), request('dashboard.tabs')]);
    if (document.visibilityState === 'visible') { renderMemory(memory); renderHeaviest(rows); }
  } catch {
    dot.classList.remove('live');
    byId('memoryState').textContent = 'Unavailable';
  } finally {
    sampling = false;
  }
}

function updateVisibility() {
  clearInterval(memoryTimer);
  if (document.visibilityState !== 'visible') {
    dot.classList.remove('live', 'tick');
    return;
  }
  pollMemory();
  memoryTimer = setInterval(pollMemory, 2000);
}
document.addEventListener('visibilitychange', () => {
  updateVisibility();
  if (document.visibilityState === 'visible') {
    run(loadSummary);
    run(loadProtection);
  }
});
run(loadSummary);
run(loadProtection);
updateVisibility();
