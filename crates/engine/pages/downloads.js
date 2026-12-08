'use strict';

const list = byId('downloadList');
let downloadVersion = 0;
let paused = new Set();
const expectedHashes = new Map();
const hashes = new Map();
const states = {
  in_progress: 'In progress',
  completed: 'Completed',
  interrupted: 'Interrupted',
  cancelled: 'Cancelled',
};

function downloadRow(record) {
  const domain = host(record.url);
  const icon = badge(domain || record.filename);
  const active = record.state === 'in_progress';
  const isPaused = active && paused.has(Number(record.id));
  const completed = record.state === 'completed';
  const progress = active && record.total > 0
    ? `<progress class="download-progress" value="${record.received}" max="${record.total}" aria-label="Download progress"></progress>`
    : '';
  const size = active && record.total > 0
    ? bytes(record.received) + ' / ' + bytes(record.total)
    : bytes(record.received || (completed ? record.total : 0) || 0);
  const action = (type, label) =>
    `<button class="day-select-btn" type="button" data-action="${type}" data-id="${record.id}">${label}</button>`;
  return `
    <li class="history-row download-row">
      <span class="row-favicon" data-favicon-host="${esc(domain === 'Local file' ? '' : domain)}" style="background: ${icon.background}; color: ${icon.color}">${esc(icon.letter)}</span>
      <div class="download-name">
        <span class="row-title" title="${esc(record.filename)}">${esc(record.filename)}</span>
        <span class="row-domain">${esc(domain)}</span>
      </div>
      <div class="download-name">
        <span class="row-time">${size}</span>
        <span class="download-state">${isPaused ? "Paused" : states[record.state]}</span>
        ${progress}
      </div>
      <div class="download-actions">
        ${completed ? action('open', 'Open') + action('show', 'Show in folder') + action('hash', 'SHA-256') : ''}
        ${active ? action(isPaused ? 'resume' : 'pause', isPaused ? 'Resume' : 'Pause') + action('cancel', 'Cancel') : action('remove', 'Remove')}
        ${hashes.has(Number(record.id)) ? `<div style="flex-basis:100%;display:grid;gap:6px;text-align:left"><code style="overflow-wrap:anywhere">${esc(hashes.get(Number(record.id)))}</code>${action('copy', 'Copy hash')}<input data-verify="${record.id}" aria-label="Expected SHA-256" placeholder="Paste expected hash"><output aria-live="polite"></output></div>` : ''}
      </div>
    </li>`;
}

async function refreshDownloads() {
  const version = ++downloadVersion;
  const records = await request('downloads.list');
  if (version !== downloadVersion) return;
  const focused = document.activeElement?.dataset;
  const activeAction = focused?.action;
  const activeId = focused?.id;
  list.innerHTML = records.map(downloadRow).join('');
  applyFavicons(list);
  for (const input of list.querySelectorAll('[data-verify]')) {
    input.value = expectedHashes.get(input.dataset.verify) || '';
    verify(input);
    if (focused?.verify === input.dataset.verify) input.focus();
  }
  if (activeAction && activeId) {
    [...list.querySelectorAll('button')].find((button) =>
      button.dataset.action === activeAction && button.dataset.id === activeId)?.focus();
  }
  byId('downloadCount').textContent = records.length + (records.length === 1 ? ' item' : ' items');
  byId('downloadCard').hidden = !records.length;
  byId('emptyState').classList.toggle('visible', !records.length);
  byId('clearDownloads').disabled = !records.some((record) => record.state !== 'in_progress');
}

list.addEventListener('click', (event) => {
  const action = event.target.closest('[data-action]');
  if (!action) return;
  const { action: type, id } = action.dataset;
  run(async () => {
    const payload = { id: Number(id) };
    if (type === 'hash') {
      let result = await request('downloads.hash', payload);
      while (!result.hash) {
        showStatus(`Hashing ${bytes(result.received)} / ${bytes(result.total)}`);
        await new Promise(resolve => setTimeout(resolve, 250));
        result = await request('downloads.hash', payload);
      }
      hashes.set(payload.id, result.hash);
      await refreshDownloads();
      return;
    }
    if (type === 'copy') {
      await navigator.clipboard.writeText(hashes.get(payload.id));
      return;
    }
    await request('downloads.' + type, payload);
  });
});
function verify(target) {
  const expected = target.value.trim().replace(/^sha256:/i, '').trim().toLowerCase();
  const valid = /^[0-9a-f]{64}$/.test(expected);
  const match = valid && hashes.get(Number(target.dataset.verify)) === expected;
  const output = target.nextElementSibling;
  output.textContent = !expected ? '' : !valid ? 'That isn’t a SHA-256 hash' : match ? 'Hash matches' : 'Don’t open this file';
  output.style.color = match ? 'var(--brand-teal)' : 'var(--danger)';
}
list.addEventListener('input', ({ target }) => {
  if (!target.matches('[data-verify]')) return;
  expectedHashes.set(target.dataset.verify, target.value);
  verify(target);
});
bridge?.addEventListener('message', ({ data }) => {
  if (!Array.isArray(data.pausedDownloads)) return;
  const next = new Set(data.pausedDownloads);
  if (next.size === paused.size && [...next].every(id => paused.has(id))) return;
  paused = next;
  run(refreshDownloads);
});
byId('clearDownloads').addEventListener('click', () => run(async () => {
  await request('downloads.clear');
  showStatus('Download list cleared');
}));
listeners.add(refreshDownloads);
run(refreshDownloads);
