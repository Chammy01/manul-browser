'use strict';

(() => {
  let data;
  let lockTimer;
  let busy = false;
  let refreshVersion = 0;
  const mask = '••••••••••';
  const text = (element, value, className) => {
    const node = document.createElement(element);
    node.textContent = value;
    if (className) node.className = className;
    return node;
  };
  function button(label, action, className = 'btn-ghost') {
    const node = text('button', label, className);
    node.type = 'button';
    node.addEventListener('click', () => perform(action));
    return node;
  }
  function perform(action) {
    if (busy) return;
    busy = true;
    run(async () => {
      try {
        await action();
      } finally {
        busy = false;
      }
    });
  }
  function date(seconds) {
    return new Date(seconds * 1000).toLocaleDateString();
  }
  // The engine delivers this reply only to this document and request.
  Object.defineProperty(window, 'manulPasswordReply', { value: (id, password) => {
    const pending = requests.get(id);
    if (!pending) return;
    clearTimeout(pending.timeout);
    requests.delete(id);
    pending.resolve(password);
  } });

  async function refresh() {
    const version = ++refreshVersion;
    const snapshot = await request('passwords.list');
    if (version !== refreshVersion) return;
    data = snapshot;
    byId('savedCount').textContent = data.rows.length;
    byId('neverCount').textContent = data.never.length;
    byId('importButton').disabled = data.private;
    if (data.private) byId('importWarning').textContent = 'Import passwords in a regular window.';
    renderSaved();
    renderNever();
    renderLock(data.remaining);
  }
  function conceal() {
    for (const node of document.querySelectorAll('.revealed')) {
      node.textContent = mask;
      node.classList.remove('revealed');
      const toggle = node.closest('.password-row').querySelector('[data-reveal]');
      toggle.textContent = 'Reveal';
      toggle.setAttribute('aria-pressed', 'false');
    }
    for (const form of document.querySelectorAll('.password-edit')) {
      form.reset();
      form.remove();
    }
  }
  function renderLock(remaining) {
    clearTimeout(lockTimer);
    const unlocked = remaining > 0;
    byId('lockNote').classList.toggle('unlocked', unlocked);
    byId('lockTitle').textContent = unlocked ? 'Unlocked' : 'Locked';
    byId('lockText').textContent = unlocked ? 'Locks again after 5 minutes without password activity.' :
      'Windows encrypts your passwords on this PC. Reveal, copy, edit and import use Windows Hello.';
    byId('lockButton').textContent = unlocked ? 'Lock now' : 'Unlock with Windows Hello';
    if (unlocked) lockTimer = setTimeout(() => renderLock(0), remaining);
    else conceal();
  }
  async function refreshLock() {
    const status = await request('passwords.list');
    renderLock(status.remaining);
  }
  byId('lockButton').addEventListener('click', () => perform(async () => {
    const unlocked = byId('lockNote').classList.contains('unlocked');
    await request(unlocked ? 'passwords.lock' : 'passwords.unlock');
    await refreshLock();
  }));

  function renderSaved() {
    const query = byId('search').value.trim().toLocaleLowerCase();
    const rows = data.rows.filter(({ origin, username }) =>
      origin.toLocaleLowerCase().includes(query) || username.toLocaleLowerCase().includes(query));
    byId('savedRows').replaceChildren(...rows.map(savedRow));
    byId('empty').hidden = rows.length > 0;
    byId('empty').textContent = query ? 'No saved passwords match your search.' : 'No saved passwords yet.';
  }
  function savedRow(row) {
    const { id, origin, username, lastUsed } = row;
    const container = document.createElement('div');
    const line = text('div', '', 'password-row');
    const site = document.createElement('div');
    site.append(text('p', origin), text('p', lastUsed ? 'Used ' + date(lastUsed) : 'Never used', 'password-meta'));
    const secret = text('code', mask);
    const reveal = button('Reveal', async () => {
      if (secret.classList.contains('revealed')) {
        secret.textContent = mask;
        secret.classList.remove('revealed');
        reveal.textContent = 'Reveal';
        reveal.setAttribute('aria-pressed', 'false');
        return;
      }
      secret.textContent = await request('passwords.reveal', { id });
      secret.classList.add('revealed');
      reveal.textContent = 'Hide';
      reveal.setAttribute('aria-pressed', 'true');
      await refreshLock();
    });
    reveal.dataset.reveal = '';
    reveal.setAttribute('aria-pressed', 'false');
    const actions = text('div', '', 'password-actions');
    actions.append(reveal, button('Copy', async () => {
      await request('passwords.copy', { id });
      await refreshLock();
      showStatus('Copied. Clears in 30 seconds if the clipboard stays unchanged.');
    }));
    if (!data.private) actions.append(button('Edit', async () => {
      await request('passwords.unlock');
      await refreshLock();
      if (!container.querySelector('form')) editRow(container, id);
    }), button('Delete', async () => {
      await request('passwords.delete', { id });
      await refresh();
    }, 'btn-danger'));
    line.append(site, text('p', username || 'No username'), secret, actions);
    container.append(line);
    return container;
  }
  function editRow(container, id) {
    const form = text('form', '', 'password-edit');
    const label = text('label', 'New password');
    const input = document.createElement('input');
    input.className = 'password-input';
    input.type = 'password';
    input.autocomplete = 'new-password';
    input.required = true;
    label.append(input);
    const save = text('button', 'Save', 'btn-accent');
    save.type = 'submit';
    form.append(label, button('Cancel', () => {
      form.reset();
      form.remove();
    }), save);
    form.addEventListener('submit', (event) => {
      event.preventDefault();
      perform(async () => {
        const saving = sendPasswordEdit(id, input.value);
        form.reset();
        await saving;
        form.remove();
        await refresh();
        showStatus('Password updated.');
      });
    });
    container.append(form);
    input.focus();
  }
  function sendPasswordEdit(id, password) {
    return new Promise((resolve, reject) => {
      const requestId = documentId + '-' + ++requestNumber;
      const timeout = setTimeout(() => {
        requests.delete(requestId);
        reject(new Error('Manul did not respond.'));
      }, 60000);
      requests.set(requestId, { resolve, reject, timeout });
      bridge.postMessage('manul|password-edit|' + JSON.stringify([id, requestId, password]));
    });
  }
  function renderNever() {
    byId('neverRows').replaceChildren(...data.never.map(([origin, added]) => {
      const line = text('div', '', 'setting-row');
      const detail = text('div', '', 'setting-row-text');
      detail.append(text('p', origin), text('p', 'Added ' + date(added), 'password-meta'));
      line.append(detail);
      if (!data.private) line.append(button('Remove', async () => {
        await request('passwords.removeNever', { origin });
        await refresh();
      }, 'btn-danger'));
      return line;
    }));
    if (!data.never.length) byId('neverRows').append(text('p', 'No sites on the never-saved list.', 'password-empty'));
  }
  byId('search').addEventListener('input', () => { if (data) renderSaved(); });
  byId('importButton').addEventListener('click', () => perform(async () => {
    const result = await request('passwords.import', { overwrite: byId('conflicts').value === 'replace' });
    if (result) {
      const summary = byId('importResult');
      summary.textContent = result.added + ' added · ' + result.updated + ' updated · ' + result.skipped + ' skipped';
      summary.hidden = false;
    }
    await refresh();
  }));
  for (const link of document.querySelectorAll('nav a')) {
    link.addEventListener('click', () => {
      document.querySelector('nav a.active')?.classList.remove('active');
      link.classList.add('active');
    });
  }
  window.addEventListener('pagehide', conceal);
  window.addEventListener('pageshow', () => run(refresh));
  listeners.add(refresh);
})();
