'use strict';

const containerList = byId('containerList');
const containerModal = byId('containerModal');
const containerName = byId('containerNameInput');
const nameGroup = byId('modalNameGroup');
const colorGroup = byId('modalColorGroup');
const swatches = [...byId('colorSwatches').querySelectorAll('[data-color]')];
const colors = {
  default: '#58585b',
  teal: '#34C7B6',
  blue: '#7CB7FF',
  lavender: '#BDA0FF',
  primary: '#2D5B8A',
};
const cookieToggle = byId('cookieAutoDeleteToggle');
const delaySelect = byId('cookieDelaySelect');
const fingerprintToggle = byId('fingerprintToggle');
const delays = { immediate: 0, '1m': 60, '15m': 900 };
let containers = [];
let modal;
let selectedColor;
let focusBeforeModal;
let saving = false;

function renderContainers(rows) {
  containers = rows;
  byId('sidebarContainerCount').textContent = rows.length;
  containerList.innerHTML = rows.map(({ id, name, color, tabs, size }) => {
    const implicit = id === null;
    const disabled = implicit ? 'disabled' : '';
    return `
      <li class="container-row" data-id="${id}">
        <div class="container-info">
          <span class="container-dot" style="background: ${colors[color]};"></span>
          <div class="container-meta-wrap">
            <div class="container-name-line">
              <span class="container-name">${esc(name)}</span>
              ${implicit ? '<span class="default-badge">Default</span>' : ''}
            </div>
            <div class="container-stats">
              <span>${tabs} ${tabs === 1 ? 'tab' : 'tabs'}</span>
              <span class="stat-sep">•</span>
              <span>${bytes(size)} used</span>
            </div>
          </div>
        </div>
        <div class="container-actions">
          <button class="action-chip" type="button" data-action="rename" ${disabled}>Rename</button>
          <button class="action-chip" type="button" data-action="color" ${disabled}>Change color</button>
          <button class="action-chip" type="button" data-action="clear">Clear data</button>
          <button class="btn-subtle-danger" type="button" data-action="delete"
            ${implicit ? 'disabled title="Default container cannot be deleted"' : ''}>Delete</button>
        </div>
      </li>`;
  }).join('');
}

function renderSites(list, count, sites, disabled = false) {
  byId(count).textContent = `${sites.length} ${sites.length === 1 ? 'site' : 'sites'}`;
  byId(list).innerHTML = sites.map(site => `
    <li class="site-row">
      <div class="site-left">
        <span class="site-badge">${esc(site[0].toUpperCase())}</span>
        <span class="site-domain">${esc(site)}</span>
      </div>
      <button class="btn-subtle-danger" type="button" data-host="${esc(site)}"
        ${disabled ? 'disabled' : ''}>Remove</button>
    </li>`).join('') || '<li class="site-empty">No sites added</li>';
}

async function refresh() {
  const state = await request('privacy.list');
  renderContainers(state.containers);
  cookieToggle.checked = state.autodelete;
  delaySelect.disabled = !state.autodelete;
  delaySelect.value = Object.keys(delays).find(key => delays[key] === state.delay) ?? '1m';
  fingerprintToggle.checked = state.fingerprint;
  for (const control of byId('addKeptSiteForm').elements) control.disabled = state.private;
  renderSites('keptSitesList', 'keptSitesCount', state.kept, state.private);
  renderSites('fpExceptionsList', 'fpExceptionsCount', state.exceptions);
}

function selectColor(color) {
  selectedColor = color;
  for (const swatch of swatches) {
    const active = colors[color] === swatch.dataset.color;
    swatch.classList.toggle('selected', active);
    swatch.setAttribute('aria-pressed', String(active));
  }
}

function openModal(mode, container) {
  focusBeforeModal = document.activeElement;
  modal = { mode, container };
  const [title, action] = {
    new: ['New container', 'Create container'],
    rename: ['Rename container', 'Save name'],
    color: ['Change container color', 'Save color'],
  }[mode];
  byId('containerModalTitle').textContent = title;
  byId('saveContainerModal').textContent = action;
  nameGroup.hidden = mode === 'color';
  containerName.disabled = mode === 'color';
  colorGroup.hidden = mode === 'rename';
  containerName.value = container?.name ?? '';
  selectColor(container?.color ?? 'teal');
  containerModal.classList.add('open');
  (mode === 'color' ? swatches.find(swatch => swatch.classList.contains('selected')) : containerName).focus();
}

function closeModal() {
  containerModal.classList.remove('open');
  modal = undefined;
  focusBeforeModal?.focus();
}

async function change(type, args, message) {
  await request('privacy.' + type, args);
  if (message) showStatus(message);
}

byId('newContainerBtn').addEventListener('click', () => openModal('new'));
byId('closeContainerModal').addEventListener('click', closeModal);
byId('cancelContainerModal').addEventListener('click', closeModal);
containerModal.addEventListener('click', event => {
  if (event.target === containerModal) closeModal();
});
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && modal) closeModal();
});
for (const swatch of swatches) {
  swatch.addEventListener('click', () => selectColor(
    Object.keys(colors).find(color => colors[color] === swatch.dataset.color)
  ));
}

byId('containerModalForm').addEventListener('submit', event => {
  event.preventDefault();
  if (!modal || saving) return;
  run(async () => {
    saving = true;
    try {
      const { mode, container } = modal;
      const name = containerName.value;
      if (mode === 'new') {
        await change('addContainer', { name, color: selectedColor }, 'Container created');
      } else if (mode === 'rename') {
        await change('renameContainer', { id: container.id, name }, 'Container renamed');
      } else {
        await change('colorContainer', { id: container.id, color: selectedColor }, 'Container color updated');
      }
      closeModal();
    } finally {
      saving = false;
    }
  });
});

containerList.addEventListener('click', event => {
  const button = event.target.closest('[data-action]');
  if (!button || button.disabled) return;
  const container = containers.find(row => String(row.id) === button.closest('li').dataset.id);
  if (!container) return;
  const { id, name } = container;
  const action = button.dataset.action;
  if (action === 'rename' || action === 'color') {
    openModal(action, container);
    return;
  }
  run(async () => {
    button.disabled = true;
    try {
      if (action === 'delete') {
        if (!confirm(`Delete "${name}" and its data? Its open tabs will close.`)) return;
        await change('deleteContainer', { id }, `Deleted "${name}"`);
      } else {
        await change('clearContainer', { id }, `Cleared cookies and storage for "${name}"`);
      }
    } finally {
      button.disabled = false;
    }
  });
});

for (const [control, type, payload] of [
  [cookieToggle, 'cookieAutodelete', () => ({ enabled: cookieToggle.checked })],
  [delaySelect, 'cookieDelay', () => ({ seconds: delays[delaySelect.value] })],
  [fingerprintToggle, 'fingerprint', () => ({ enabled: fingerprintToggle.checked })],
]) {
  control.addEventListener('change', () => run(async () => {
    try {
      await change(type, payload(), 'Settings updated');
    } catch (error) {
      await refresh();
      throw error;
    }
  }));
}

for (const [form, input, list, type, flag] of [
  ['addKeptSiteForm', 'keptSiteInput', 'keptSitesList', 'keepCookies', 'keep'],
  ['addFpExceptionForm', 'fpExceptionInput', 'fpExceptionsList', 'fingerprintException', 'off'],
]) {
  byId(form).addEventListener('submit', event => {
    event.preventDefault();
    const field = byId(input);
    run(async () => {
      await change(type, { host: field.value, [flag]: true }, 'Site added');
      field.value = '';
    });
  });
  byId(list).addEventListener('click', event => {
    const button = event.target.closest('[data-host]');
    if (button && !button.disabled) {
      run(() => change(type, { host: button.dataset.host, [flag]: false }, 'Site removed'));
    }
  });
}

const nav = [...document.querySelectorAll('.nav-btn')];
for (const button of nav) {
  button.addEventListener('click', () => {
    for (const item of nav) item.classList.toggle('active', item === button);
    byId(button.dataset.target).scrollIntoView({ block: 'start' });
  });
}

listeners.add(refresh);
document.addEventListener('visibilitychange', () => {
  if (!document.hidden) run(refresh);
});
run(refresh);
