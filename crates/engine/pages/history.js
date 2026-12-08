'use strict';

let items = [];
let next = null;
let activeFilter = 'all';
let listVersion = 0;
let searchDelay;
const selected = new Set();
const search = byId('historySearch');
const groups = byId('dayGroups');
const clearModal = byId('clearModal');
const clearButton = byId('confirmClearData');
const loadMore = byId('loadMore');
const filters = document.querySelectorAll('[data-filter]');
const dayFormat = new Intl.DateTimeFormat('en-US', {
  weekday: 'long', month: 'long', day: 'numeric',
});
const timeFormat = new Intl.DateTimeFormat('en-GB', {
  hour: '2-digit', minute: '2-digit', hourCycle: 'h23',
});

function visitDate(visit) {
  return new Date(visit.visited_at * 1000);
}

function dateKey(date) {
  return date.getFullYear() + '-' + date.getMonth() + '-' + date.getDate();
}

function dayGroups() {
  const now = new Date();
  const today = dateKey(now);
  now.setDate(now.getDate() - 1);
  const yesterday = dateKey(now);
  const days = new Map();
  for (const visit of items) {
    const date = visitDate(visit);
    const key = dateKey(date);
    if (!days.has(key)) {
      const formatted = dayFormat.format(date);
      const filter = key === today ? 'today' : key === yesterday ? 'yesterday' : 'earlier';
      days.set(key, {
        key, filter, visits: [],
        label: filter === 'today' ? 'Today' : filter === 'yesterday' ? 'Yesterday' : formatted,
        subtitle: filter === 'earlier' ? date.getFullYear() : formatted,
      });
    }
    days.get(key).visits.push(visit);
  }
  return [...days.values()];
}

function renderHistory() {
  const days = dayGroups();
  const visible = days.filter((day) => activeFilter === 'all' || day.filter === activeFilter);
  for (const filter of ['all', 'today', 'yesterday', 'earlier']) {
    const count = days.filter((day) => filter === 'all' || day.filter === filter)
      .reduce((total, day) => total + day.visits.length, 0);
    byId('count-' + filter).textContent = count + (next !== null ? '+' : '');
  }
  groups.innerHTML = visible.map((day) => `
    <section class="day-card" aria-label="${esc(day.label)}">
      <div class="day-header">
        <div class="day-title-wrap">
          <h2 class="day-title">${esc(day.label)}</h2>
          <span class="day-subtitle">${esc(day.subtitle)}</span>
        </div>
        <button class="day-select-btn" type="button" data-select-day="${day.key}">Select day</button>
      </div>
      <ul class="history-list">${day.visits.map(visitMarkup).join('')}</ul>
    </section>`).join('');
  applyFavicons(groups);

  byId('emptyState').classList.toggle('visible', visible.length === 0);
  const empty = !items.length && !search.value.trim();
  byId('emptyTitle').textContent = empty ? 'Your browsing history is clear' : 'No matching history entries';
  byId('emptyDesc').textContent = empty
    ? 'Pages you visit in Manul will appear here, grouped by day.'
    : 'Try a different search term or switch to All History.';
  loadMore.hidden = next === null;
  updateSelection();
}

function visitMarkup(visit) {
  const domain = host(visit.url);
  const title = visit.title || visit.url;
  const icon = badge(domain || title);
  return `
    <li class="history-row" data-id="${visit.id}">
      <input type="checkbox" class="row-check" data-check-id="${visit.id}" aria-label="Select ${esc(title)}">
      <span class="row-time">${timeFormat.format(visitDate(visit))}</span>
      <span class="row-favicon" data-favicon-host="${esc(domain === 'Local file' ? '' : domain)}" style="background: ${icon.background}; color: ${icon.color}">${esc(icon.letter)}</span>
      <div class="row-main">
        <a class="row-title" href="#" title="${esc(visit.url)}">${esc(title)}</a>
        <span class="row-domain">${esc(domain)}</span>
      </div>
      <button class="row-delete" type="button" data-delete-id="${visit.id}" title="Remove from history" aria-label="Remove ${esc(title)}">
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
      </button>
    </li>`;
}

function updateSelection() {
  for (const card of groups.querySelectorAll('.day-card')) {
    const checks = [...card.querySelectorAll('[data-check-id]')];
    for (const check of checks) {
      check.checked = selected.has(Number(check.dataset.checkId));
      check.closest('.history-row').classList.toggle('selected', check.checked);
    }
    card.querySelector('.day-select-btn').textContent = checks.every((check) => check.checked)
      ? 'Deselect day' : 'Select day';
  }
  byId('selectedCount').textContent = selected.size;
  byId('selectionBar').classList.toggle('visible', selected.size > 0);
}

async function loadHistory(append = false) {
  const version = ++listVersion;
  const query = search.value;
  loadMore.disabled = true;
  try {
    const data = await request('history.list', { query, before: append ? next : null });
    if (version !== listVersion || query !== search.value) return;
    items = append ? [...items, ...data.items] : data.items;
    next = data.next;
    const displayed = new Set(items.map((item) => item.id));
    for (const id of selected) if (!displayed.has(id)) selected.delete(id);
    renderHistory();
  } finally {
    if (version === listVersion) loadMore.disabled = false;
  }
}

function changeSearch() {
  byId('searchClear').classList.toggle('visible', search.value.length > 0);
  selected.clear();
  updateSelection();
  clearTimeout(searchDelay);
  searchDelay = setTimeout(() => run(loadHistory), 130);
}

async function removeVisits(ids) {
  if (!ids.length) return;
  await request('history.delete', { ids });
  ids.forEach((id) => selected.delete(id));
  updateSelection();
  const count = ids.length;
  showStatus(count === 1 ? 'Removed 1 entry from history' : `Deleted ${count} entries from history`);
}

groups.addEventListener('change', (event) => {
  const check = event.target.closest('[data-check-id]');
  if (!check) return;
  const id = Number(check.dataset.checkId);
  if (check.checked) selected.add(id);
  else selected.delete(id);
  updateSelection();
});
groups.addEventListener('click', (event) => {
  const remove = event.target.closest('[data-delete-id]');
  if (remove) run(() => removeVisits([Number(remove.dataset.deleteId)]));
  const select = event.target.closest('[data-select-day]');
  if (select) {
    const checks = [...select.closest('.day-card').querySelectorAll('[data-check-id]')];
    const deselect = checks.every((check) => check.checked);
    for (const check of checks) {
      const id = Number(check.dataset.checkId);
      if (deselect) selected.delete(id);
      else selected.add(id);
    }
    updateSelection();
  }
});
for (const type of ['click', 'auxclick']) {
  groups.addEventListener(type, (event) => {
    const link = event.target.closest('a.row-title');
    if (!link) return;
    const id = Number(link.closest('.history-row').dataset.id);
    const item = items.find((visit) => visit.id === id);
    if (item) navigate(event, item.url);
  });
}

filters.forEach((button) => button.addEventListener('click', () => {
  activeFilter = button.dataset.filter;
  filters.forEach((filter) => filter.classList.toggle('active', button === filter));
  renderHistory();
}));
search.addEventListener('input', changeSearch);
byId('searchClear').addEventListener('click', () => {
  search.value = '';
  changeSearch();
  search.focus();
});
byId('cancelSelection').addEventListener('click', () => {
  selected.clear();
  updateSelection();
});
byId('deleteSelected').addEventListener('click', () => run(() => removeVisits([...selected])));
loadMore.addEventListener('click', () => run(() => loadHistory(true)));

function closeClearModal() {
  if (clearButton.disabled) return;
  clearModal.classList.remove('open');
  byId('openClearModal').focus();
}

byId('openClearModal').addEventListener('click', () => {
  byId('optStats').checked = false;
  clearModal.classList.add('open');
  byId('timeRangeSelect').focus();
  byId('cacheSize').textContent = 'Calculating disk space…';
  run(async () => {
    const size = await request('history.cacheSize');
    byId('cacheSize').textContent = 'Frees up ~' + bytes(size) + ' of local disk space';
  });
});
byId('closeClearModal').addEventListener('click', closeClearModal);
byId('cancelClearModal').addEventListener('click', closeClearModal);
clearModal.addEventListener('click', (event) => {
  if (event.target === clearModal) closeClearModal();
});
document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape' && clearModal.classList.contains('open')) closeClearModal();
});
clearButton.addEventListener('click', () => run(async () => {
  const range = byId('timeRangeSelect').value;
  const options = {
    range,
    history: byId('optHistory').checked,
    cookies: byId('optCookies').checked,
    cache: byId('optCache').checked,
    downloads: byId('optDownloads').checked,
    stats: byId('optStats').checked,
  };
  const browsingData = options.history || options.cookies || options.cache || options.downloads;
  if (!browsingData && !options.stats) return;
  clearButton.disabled = true;
  try {
    await request('history.clear', options);
  } finally {
    clearButton.disabled = false;
  }
  closeClearModal();
  const ranges = { hour: 'last hour', today: 'last 24 hours', week: 'last 7 days', all: 'all time' };
  const cleared = [];
  if (browsingData) cleared.push('browsing data for ' + ranges[range]);
  if (options.stats) cleared.push('Shields statistics for all time');
  showStatus('Cleared ' + cleared.join(' and '));
}));

listeners.add(loadHistory);
run(loadHistory);
