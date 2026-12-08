'use strict';

const sourceEditor = byId('scriptSource');
const lineNumbers = byId('lineNumbers');
const metadataError = byId('metadataError');
const saveButton = byId('saveScript');
const params = new URLSearchParams(location.search);
const site = params.get('new');
const selected = params.get('select');
let records = [];
let draft;
let validation;
let validationTimer;
let pendingAction;
let busy = false;

function dirty() {
  return Boolean(draft && (draft.id === null || draft.savedSource !== sourceEditor.value));
}

function renderList() {
  const items = byId('scriptItems');
  items.replaceChildren();
  if (!records.length) {
    const empty = document.createElement('p');
    empty.className = 'script-empty';
    empty.textContent = 'No scripts or styles yet.';
    items.append(empty);
    return;
  }
  for (const [kind, label] of [['js', 'Scripts'], ['css', 'Styles']]) {
    const rows = records.filter((row) => row.kind === kind);
    if (!rows.length) continue;
    const heading = document.createElement('h2');
    heading.className = 'script-group';
    heading.textContent = label;
    items.append(heading);
    for (const row of rows) {
      const entry = document.createElement('div');
      entry.className = 'script-row';
      const choose = document.createElement('button');
      choose.type = 'button';
      choose.className = 'script-choice';
      if (row.id === draft?.id) choose.setAttribute('aria-current', 'true');
      choose.innerHTML = '<span class="kind ' + kind + '">' + kind.toUpperCase()
        + '</span><span class="who"><span></span><span class="detail"></span></span>';
      const details = choose.querySelector('.who');
      details.firstChild.textContent = row.name;
      const firstRule = row.meta?.matches[0] ?? row.meta?.includes[0] ?? 'No URL rules';
      details.lastChild.textContent = firstRule + ' · '
        + (row.enabled ? (row.meta?.run_at ?? 'Invalid metadata') : 'Off');
      choose.onclick = () => {
        if (draft?.id !== row.id) leaveDraft(() => openRecord(row.id));
      };
      const toggle = document.createElement('input');
      toggle.type = 'checkbox';
      toggle.className = 'script-toggle';
      toggle.checked = row.enabled;
      toggle.setAttribute('aria-label', 'Enable ' + row.name);
      toggle.onchange = () => {
        const enabled = toggle.checked;
        toggle.checked = row.enabled;
        perform(async () => {
          const result = await request('scripts.enable', { id: row.id, enabled });
          await reloadList();
          if (result.warning) showStatus(result.warning);
        });
      };
      entry.append(choose, toggle);
      items.append(entry);
    }
  }
}

async function reloadList() {
  records = await request('scripts.list');
  renderList();
}

function updateControls() {
  saveButton.disabled = busy || !dirty() || !validation?.meta;
  byId('deleteScript').disabled = busy || !draft;
  byId('exportScript').disabled = busy || !draft?.id;
  if (!draft) return;
  const state = byId('editorState');
  state.textContent = dirty() ? 'Unsaved' : 'Saved';
  state.classList.toggle('unsaved', dirty());
  byId('editorName').textContent = validation?.meta?.name || draft.name;
  byId('deleteScript').textContent = draft.id ? 'Delete' : 'Discard';
}

function updateCursor() {
  const prefix = sourceEditor.value.slice(0, sourceEditor.selectionStart);
  const line = prefix.split('\n').length;
  const column = prefix.length - prefix.lastIndexOf('\n');
  byId('cursorPosition').textContent = 'Ln ' + line + ', Col ' + column;
}

function updateGutter() {
  const count = sourceEditor.value.split('\n').length;
  lineNumbers.textContent = Array.from({ length: count }, (_, index) => index + 1).join('\n');
  lineNumbers.scrollTop = sourceEditor.scrollTop;
}

function renderRules(id, rules, emptyText) {
  const node = byId(id);
  node.replaceChildren();
  for (const rule of rules) {
    const chip = document.createElement('code');
    chip.textContent = rule;
    node.append(chip);
  }
  if (!rules.length) node.textContent = emptyText;
}

function renderMetadata(result) {
  validation = result;
  const error = result?.error;
  metadataError.hidden = !error;
  metadataError.textContent = error
    ? (error.line ? 'Line ' + error.line + ' · ' : '') + error.message : '';
  if (error?.line) metadataError.setAttribute('aria-label', metadataError.textContent + ' Go to line.');
  else metadataError.removeAttribute('aria-label');
  const meta = result?.meta;
  renderRules('matchRules', meta ? [...meta.matches, ...meta.includes] : [],
    meta ? 'No matching URLs' : '—');
  renderRules('excludeRules', meta?.excludes ?? [], meta ? 'None' : '—');
  byId('runAt').textContent = meta?.run_at ?? '—';
  updateControls();
}

function validateDraft() {
  clearTimeout(validationTimer);
  const current = draft;
  const source = sourceEditor.value;
  renderMetadata(undefined);
  const encoded = new TextEncoder().encode(JSON.stringify(source));
  if (encoded.length > 250 * 1024) {
    renderMetadata({ error: { message: 'Use a source file smaller than 250 KB after encoding.' } });
    return;
  }
  validationTimer = setTimeout(async () => {
    try {
      const result = await request('scripts.validate', { kind: current.kind, source });
      if (draft === current && sourceEditor.value === source) renderMetadata(result);
    } catch (error) {
      if (draft === current && sourceEditor.value === source) {
        renderMetadata({ error: { message: error.message } });
      }
    }
  }, 180);
}

function showDraft(next) {
  clearTimeout(validationTimer);
  draft = next;
  byId('emptyEditor').hidden = Boolean(next);
  for (const id of ['editorHead', 'editorBody', 'editorFoot']) byId(id).hidden = !next;
  if (next) {
    sourceEditor.value = next.source;
    sourceEditor.setSelectionRange(0, 0);
    sourceEditor.scrollTop = 0;
    const kind = byId('editorKind');
    kind.className = 'kind ' + next.kind;
    kind.textContent = next.kind.toUpperCase();
    byId('savedAt').textContent = next.updated_at
      ? 'Last saved ' + new Date(next.updated_at * 1000).toLocaleString() : '';
    updateGutter();
    updateCursor();
    if (next.meta) renderMetadata({ meta: next.meta });
    else validateDraft();
  }
  renderList();
}

function template(kind, hostname) {
  const title = kind === 'css' ? 'New style' : 'New user script';
  const name = hostname ? hostname : title;
  const pattern = '*://' + (hostname || 'example.com') + '/*';
  if (kind === 'css') {
    return { name, source: '/* ==UserStyle==\n * @name ' + name + '\n * @match ' + pattern
      + '\n * ==/UserStyle== */\n\n' };
  }
  return { name, source: '// ==UserScript==\n// @name ' + name + '\n// @match ' + pattern
    + '\n// @run-at document-idle\n// ==/UserScript==\n\n' };
}

function newDraft(kind, hostname = '', source = null) {
  const initial = template(kind, hostname);
  showDraft({ id: null, kind, name: initial.name, source: source ?? initial.source });
  sourceEditor.focus();
}

function confirmAction(message, label, action) {
  pendingAction = action;
  byId('confirmText').textContent = message;
  byId('acceptAction').textContent = label;
  byId('confirmAction').hidden = false;
  byId('cancelAction').focus();
}

function dismissConfirmation() {
  pendingAction = undefined;
  byId('confirmAction').hidden = true;
}

function perform(action) {
  if (busy) return;
  dismissConfirmation();
  busy = true;
  sourceEditor.readOnly = true;
  updateControls();
  run(async () => {
    try {
      await action();
    } finally {
      busy = false;
      sourceEditor.readOnly = false;
      updateControls();
    }
  });
}

function leaveDraft(action) {
  if (busy) return;
  if (dirty()) confirmAction('Discard your unsaved changes?', 'Discard', action);
  else perform(action);
}

async function openRecord(id) {
  const row = await request('scripts.get', { id });
  showDraft({ ...row, savedSource: row.source });
}

function saveDraft() {
  if (saveButton.disabled) return;
  perform(async () => {
    const source = sourceEditor.value;
    const result = draft.id
      ? await request('scripts.save', { id: draft.id, source })
      : await request('scripts.create', { kind: draft.kind, source });
    renderMetadata(result);
    if (result.error) {
      metadataError.focus();
      return;
    }
    draft.id = result.id;
    draft.name = result.meta.name;
    draft.savedSource = source;
    byId('savedAt').textContent = 'Last saved ' + new Date().toLocaleString();
    await reloadList();
    if (result.warning) showStatus(result.warning);
  });
}

byId('acceptAction').onclick = () => { if (pendingAction) perform(pendingAction); };
byId('cancelAction').onclick = () => { dismissConfirmation(); sourceEditor.focus(); };
byId('newScript').onclick = () => leaveDraft(() => newDraft('js'));
byId('newStyle').onclick = () => leaveDraft(() => newDraft('css'));
byId('importScript').onclick = () => {
  if (!busy) byId('scriptFile').click();
};
byId('scriptFile').onchange = () => {
  const input = byId('scriptFile');
  const file = input.files[0];
  input.value = '';
  if (!file) return;
  const kind = file.name.toLowerCase().match(/\.user\.(js|css)$/)?.[1];
  if (!kind || file.size > 250 * 1024) {
    showStatus('Choose a .user.js or .user.css file under 250 KB.');
    return;
  }
  leaveDraft(async () => newDraft(kind, '', await file.text()));
};
byId('deleteScript').onclick = () => {
  if (!draft.id) {
    leaveDraft(() => showDraft(undefined));
    return;
  }
  confirmAction('Delete “' + draft.name + '”?', 'Delete', async () => {
    const result = await request('scripts.delete', { id: draft.id });
    showDraft(undefined);
    await reloadList();
    if (result.warning) showStatus(result.warning);
  });
};
byId('exportScript').onclick = () => perform(async () => {
  const row = await request('scripts.export', { id: draft.id });
  const url = URL.createObjectURL(new Blob([row.source], { type: 'text/plain;charset=utf-8' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = (row.name.replace(/[<>:"/\\|?*\u0000-\u001f]/g, '_').slice(0, 120) || 'script')
    + '.user.' + row.kind;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
});
saveButton.onclick = saveDraft;
sourceEditor.addEventListener('input', () => {
  updateGutter();
  updateCursor();
  validateDraft();
});
document.addEventListener('selectionchange', updateCursor);
sourceEditor.addEventListener('scroll', () => { lineNumbers.scrollTop = sourceEditor.scrollTop; });
metadataError.onclick = () => {
  if (!validation?.error?.line) return;
  const lines = sourceEditor.value.split('\n');
  const index = validation.error.line - 1;
  const start = lines.slice(0, index).reduce((offset, line) => offset + line.length + 1, 0);
  sourceEditor.focus();
  sourceEditor.setSelectionRange(start, start + (lines[index]?.length ?? 0));
  sourceEditor.scrollTop = index * parseFloat(getComputedStyle(sourceEditor).lineHeight);
};
document.addEventListener('keydown', (event) => {
  if (event.ctrlKey && !event.altKey && event.key.toLowerCase() === 's') {
    event.preventDefault();
    saveDraft();
  } else if (event.key === 'Escape' && pendingAction) {
    dismissConfirmation();
    sourceEditor.focus();
  }
});

perform(async () => {
  await reloadList();
  if (site && /^(?:[a-z\d_.-]+|\[[\da-f:]+\])$/i.test(site)) newDraft('js', site);
  else if (records.length) {
    await openRecord(records.find((row) => row.id === selected)?.id ?? records[0].id);
    if (selected) byId('scriptItems').querySelector('[aria-current=true]')?.scrollIntoView({ block: 'nearest' });
  }
});
