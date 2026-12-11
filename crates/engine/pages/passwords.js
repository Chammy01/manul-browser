'use strict';

(() => {
  let data;
  let lockTimer;
  let busy = false;
  let refreshVersion = 0;
  let auditFilter = 'all';
  let generatedPassword = '';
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
    byId('exportButton').disabled = data.private;
    byId('exportWarning').hidden = !data.private;
    byId('auditButton').disabled = !data.rows.length;
    byId('auditSummary').hidden = !data.audit;
    byId('auditFilters').hidden = !data.audit;
    if (data.audit) {
      byId('auditSummary').textContent = data.audit.weak + ' weak · ' + data.audit.reused + ' reused';
    }
    renderSaved();
    renderNever();
    renderLock(data.remaining, data.vault, data.hello);
  }
  function clearAuditUi() {
    // Audit flags live only until the vault locks (the backend drops its
    // cache at the same points), so the page drops them here too.
    auditFilter = 'all';
    for (const chip of document.querySelectorAll('[data-audit-filter]')) {
      chip.setAttribute('aria-pressed', String(chip.dataset.auditFilter === 'all'));
    }
    byId('auditSummary').hidden = true;
    byId('auditFilters').hidden = true;
    if (data?.rows) {
      for (const row of data.rows) {
        row.weak = false;
        row.reusedCount = 0;
      }
      if (data.audit) data.audit = null;
    }
  }
  function conceal() {
    clearAuditUi();
    generatedPassword = '';
    const generated = byId('genOutput');
    if (generated) {
      generated.value = '';
      generated.hidden = true;
    }
    byId('genCopyButton').disabled = true;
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
    if (data) renderSaved();
  }
  // v2 vault state: 'v1' (Windows account only), 'locked' or 'unlocked'.
  let vaultState = 'v1';
  function renderLock(remaining, vault = vaultState, hello = true) {
    clearTimeout(lockTimer);
    vaultState = vault;
    const unlocked = vault === 'unlocked' && remaining > 0;
    const note = byId('lockNote');
    note.classList.toggle('unlocked', unlocked);
    byId('lockTitle').textContent = unlocked ? 'Unlocked' :
      vault === 'v1' ? 'Windows account only' : 'Locked';
    byId('lockText').textContent = unlocked ? 'Locks again after 5 minutes without password activity.' :
      vault === 'v1' ?
        (hello ? 'Passwords are protected by your Windows account. Unlock with Windows Hello to protect them at rest.' :
          'Passwords are protected by your Windows account. Set up Windows Hello in Windows Settings to protect them at rest.') :
        'Reveal, copy, edit, import, export and checking use Windows Hello.';
    byId('lockButton').textContent = unlocked ? 'Lock now' : 'Unlock with Windows Hello';
    byId('helloNote').hidden = vault === 'v1';
    byId('profileNote').hidden = vault === 'v1' && !hello;
    byId('resetButton').hidden = vault === 'v1';
    if (vault === 'v1') closeReset();
    if (unlocked) lockTimer = setTimeout(() => renderLock(0, 'locked'), remaining);
    else conceal();
  }
  async function refreshLock() {
    const status = await request('passwords.list');
    renderLock(status.remaining, status.vault, status.hello);
  }
  // Only user-started actions reach here: show the explicit waiting state while
  // the Windows Hello prompt is open, then restore the real lock state.
  async function helloRequest(type, payload) {
    const note = byId('lockNote');
    note.classList.add('waiting');
    byId('lockText').textContent = 'Waiting for Windows Hello…';
    try {
      return await request(type, payload);
    } finally {
      note.classList.remove('waiting');
      await refreshLock().catch(() => {});
    }
  }
  byId('lockButton').addEventListener('click', () => perform(async () => {
    const unlocked = byId('lockNote').classList.contains('unlocked');
    if (unlocked) await request('passwords.lock');
    else await helloRequest('passwords.unlock');
    await refreshLock();
  }));
  function closeReset() {
    byId('resetForm').hidden = true;
    byId('resetForm').reset();
    byId('resetConfirm').disabled = true;
  }
  byId('resetButton').addEventListener('click', () => {
    byId('resetForm').hidden = false;
    byId('resetInput').focus();
  });
  byId('resetCancel').addEventListener('click', closeReset);
  byId('resetInput').addEventListener('input', () => {
    byId('resetConfirm').disabled = byId('resetInput').value !== 'RESET';
  });
  byId('resetForm').addEventListener('submit', (event) => {
    event.preventDefault();
    const confirm = byId('resetInput').value;
    perform(async () => {
      await request('passwords.resetVault', { confirm });
      closeReset();
      await refresh();
      showStatus('Vault reset. All saved passwords were deleted.');
    });
  });

  function renderSaved() {
    const query = byId('search').value.trim().toLocaleLowerCase();
    const rows = data.rows.filter(({ origin, username, weak, reusedCount }) =>
      (origin.toLocaleLowerCase().includes(query) || username.toLocaleLowerCase().includes(query)) &&
      (auditFilter === 'all' || (auditFilter === 'weak' && weak) || (auditFilter === 'reused' && reusedCount > 1)));
    byId('savedRows').replaceChildren(...rows.map(savedRow));
    byId('empty').hidden = rows.length > 0;
    byId('empty').textContent = query ? 'No saved passwords match your search.' :
      auditFilter === 'weak' ? 'No weak passwords.' :
      auditFilter === 'reused' ? 'No reused passwords.' : 'No saved passwords yet.';
  }
  function savedRow(row) {
    const { id, origin, username, lastUsed, weak, reusedCount } = row;
    const container = document.createElement('div');
    const line = text('div', '', 'password-row');
    const site = document.createElement('div');
    site.append(text('p', origin), text('p', lastUsed ? 'Used ' + date(lastUsed) : 'Never used', 'password-meta'));
    const badges = text('div', '', 'password-badges');
    if (weak) badges.append(text('span', 'Weak', 'password-badge password-badge-weak'));
    if (reusedCount > 1) badges.append(text('span', 'Reused on ' + reusedCount + ' sites', 'password-badge password-badge-reused'));
    if (badges.childNodes.length) site.append(badges);
    const secret = text('code', mask);
    const reveal = button('Reveal', async () => {
      if (secret.classList.contains('revealed')) {
        secret.textContent = mask;
        secret.classList.remove('revealed');
        reveal.textContent = 'Reveal';
        reveal.setAttribute('aria-pressed', 'false');
        return;
      }
      secret.textContent = await helloRequest('passwords.reveal', { id });
      secret.classList.add('revealed');
      reveal.textContent = 'Hide';
      reveal.setAttribute('aria-pressed', 'true');
      await refreshLock();
    });
    reveal.dataset.reveal = '';
    reveal.setAttribute('aria-pressed', 'false');
    const actions = text('div', '', 'password-actions');
    actions.append(reveal, button('Copy', async () => {
      await helloRequest('passwords.copy', { id });
      await refreshLock();
      showStatus('Copied. Clears in 30 seconds if the clipboard stays unchanged.');
    }));
    if (!data.private) actions.append(button('Edit', async () => {
      await helloRequest('passwords.unlock');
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
    form.append(label, button('Generate', async () => {
      input.value = await generatePassword(generatorOptionsFromPanel());
    }), button('Cancel', () => {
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
    const result = await helloRequest('passwords.import', { overwrite: byId('conflicts').value === 'replace' });
    if (result) {
      const summary = byId('importResult');
      summary.textContent = result.added + ' added · ' + result.updated + ' updated · ' + result.skipped + ' skipped';
      summary.hidden = false;
    }
    await refresh();
  }));
  byId('auditButton').addEventListener('click', () => perform(async () => {
    const report = await helloRequest('passwords.audit');
    await refresh();
    if (report) showStatus(report.weak + ' weak · ' + report.reused + ' reused');
  }));
  for (const chip of document.querySelectorAll('[data-audit-filter]')) {
    chip.addEventListener('click', () => {
      auditFilter = chip.dataset.auditFilter;
      for (const other of document.querySelectorAll('[data-audit-filter]')) {
        other.setAttribute('aria-pressed', String(other === chip));
      }
      if (data) renderSaved();
    });
  }
  function generatorOptionsFromPanel() {
    return {
      length: Number(byId('genLength').value),
      lower: byId('genLower').checked,
      upper: byId('genUpper').checked,
      digits: byId('genDigits').checked,
      symbols: byId('genSymbols').checked,
      avoidAmbiguous: byId('genAvoid').checked,
    };
  }
  // The password is created in Rust and handed to this page (shown in the
  // panel, or filled into an edit form); Rust zeroizes its own copy and
  // never logs it. No Windows Hello unlock is needed.
  async function generatePassword(options) {
    const result = await request('passwords.generate', options);
    return result.password;
  }
  byId('genLength').addEventListener('input', (event) => {
    byId('genLengthValue').textContent = event.target.value;
  });
  byId('genButton').addEventListener('click', () => perform(async () => {
    generatedPassword = await generatePassword(generatorOptionsFromPanel());
    const output = byId('genOutput');
    output.value = generatedPassword;
    output.hidden = false;
    byId('genCopyButton').disabled = false;
    output.select();
    showStatus('Generated password. It is not saved anywhere.');
  }));
  byId('genCopyButton').addEventListener('click', () => perform(async () => {
    if (!generatedPassword) return;
    // Back through Rust so the generator panel gets the same private
    // clipboard formats and 30-second auto-clear as copying a saved
    // password (the clear only fires while the clipboard is unchanged).
    await request('passwords.copyGenerated', { password: generatedPassword });
    showStatus('Copied. Clears in 30 seconds if the clipboard stays unchanged.');
  }));
  byId('exportButton').addEventListener('click', () => {
    byId('exportConfirm').hidden = false;
    byId('exportButton').hidden = true;
  });
  byId('exportCancel').addEventListener('click', () => {
    byId('exportConfirm').hidden = true;
    byId('exportButton').hidden = false;
  });
  byId('exportConfirmButton').addEventListener('click', () => perform(async () => {
    const result = await helloRequest('passwords.export');
    byId('exportConfirm').hidden = true;
    byId('exportButton').hidden = false;
    const summary = byId('exportResult');
    summary.textContent = result?.cancelled ? 'Export cancelled. Nothing was written.' :
      'Exported ' + result.count + ' passwords. Delete the plaintext file when you no longer need it.';
    summary.hidden = false;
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
