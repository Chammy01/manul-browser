'use strict';
// manul://settings. Every change saves at once ("Saved" toast); there is no Save button.

const engine = byId('engine');
const customField = byId('customField');
const customUrl = byId('customUrl');
const customMsg = byId('customMsg');
const sleepAfter = byId('sleepAfter');
const discardAfter = byId('discardAfter');
const askDownload = byId('askDownload');
const trustedScriptlets = byId('trustedScriptlets');
const smartscreen = byId('smartscreen');
const rememberSearches = byId('rememberSearches');
const updateCheck = byId('updateCheck');
const newtabMotion = byId('newtabMotion');
const verticalTabs = byId('verticalTabs');
const stillQuery = matchMedia('(prefers-reduced-motion: reduce)');
const updateButton = byId('updateLists');
const themeRadios = [...document.querySelectorAll('input[name="theme"]')];
const hosts = {
  brave: 'search.brave.com',
  duckduckgo: 'duckduckgo.com',
  startpage: 'www.startpage.com',
  google: 'www.google.com',
};
const CUSTOM_HINT = 'Put {} where the search terms go. Must start with https://';

let state = null;
let customValid = false;
let customTimer;
let saveQueue = Promise.resolve();
let updating = false;
let sawUpdate = false;

function notify(message, isError = false) {
  showStatus(message, isError);
}

function setHint(text, kind = '') {
  customMsg.textContent = text;
  customMsg.className = 'hint' + (kind ? ' ' + kind : '');
  customUrl.setAttribute('aria-invalid', String(kind === 'err'));
}

function hostOf(template) {
  try {
    return new URL(template.replace('{}', 'x')).hostname;
  } catch {
    return '';
  }
}

function ago(seconds) {
  const minutes = Math.max(0, Math.floor((Date.now() / 1000 - seconds) / 60));
  const plural = (n, unit) => `${n} ${unit}${n === 1 ? '' : 's'} ago`;
  if (minutes < 1) return 'just now';
  if (minutes < 60) return plural(minutes, 'minute');
  if (minutes < 1440) return plural(Math.floor(minutes / 60), 'hour');
  return plural(Math.floor(minutes / 1440), 'day');
}

// Discard options at or below the sleep time are unavailable (never is always allowed).
function syncDiscardChoices() {
  const sleep = Number(sleepAfter.value);
  for (const option of discardAfter.options) {
    const minutes = Number(option.value);
    option.disabled = sleep !== 0 && minutes !== 0 && minutes <= sleep;
  }
  if (discardAfter.selectedOptions[0]?.disabled) {
    discardAfter.value = [...discardAfter.options].find((option) => !option.disabled).value;
    return true;
  }
  return false;
}

function renderSearchDesc() {
  const host = engine.value === 'custom' ? hostOf(customUrl.value) : hosts[engine.value];
  byId('searchDesc').textContent = host || 'Enter a custom address below';
}

function renderLists(lists) {
  byId('ruleCount').textContent = lists.rules ? lists.rules.toLocaleString('en-US') : 'None yet';
  byId('perListRules').replaceChildren(...lists.perList.map(({ name, rules, trusted }) => {
    const row = document.createElement('div');
    const label = document.createElement('dt');
    const count = document.createElement('dd');
    label.textContent = trusted ? `${name} (trusted scriptlets)` : name;
    count.textContent = rules.toLocaleString('en-US');
    row.append(label, count);
    return row;
  }));
  byId('perListRules').hidden = lists.perList.length === 0;
  byId('listsSub').textContent = (lists.updatedAt
    ? `Updated ${ago(lists.updatedAt)}` : 'Not downloaded yet')
    + ' · refreshed every 24 hours while Manul is open';
  const scriptlets = byId('scriptletStatus');
  scriptlets.className = 'row-desc';
  scriptlets.textContent = {
    ready: lists.scriptletVersion ? `Loaded (${lists.scriptletVersion})` : 'Loaded (uBlock Origin 1.77.4)',
    missing: 'Not downloaded yet. It downloads with the next list update.',
    failed: 'Missing: the last download failed. It is retried later.',
  }[lists.scriptlets] || 'Unknown';
  if (lists.scriptlets === 'failed') scriptlets.classList.add('err');
  const status = byId('updateStatus');
  status.className = 'row-desc';
  if (lists.updating) {
    sawUpdate = true;
    status.textContent = 'Downloading the lists…';
  } else if (lists.failed) {
    status.textContent = `Could not update${lists.error ? `: ${lists.error}` : ''}. The lists in use are unchanged. It retries automatically.`;
    status.classList.add('err');
  } else if (sawUpdate) {
    status.textContent = 'Up to date';
    status.classList.add('ok');
  }
  // The row only appears while it has news: an update running, done, or failed.
  status.closest('.row').hidden = !(lists.updating || lists.failed || sawUpdate);
  updating = lists.updating;
  byId('updateSpin').hidden = !updating;
  updateButton.disabled = updating;
  byId('updateLabel').textContent = updating ? 'Updating…' : 'Update now';
}

const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;

// v0.1.6: installed copies download, verify and restart; others link to the release page.
function renderUpdate(update) {
  const install = update.install;
  const busy = install.state === 'downloading' || install.state === 'restarting';
  byId('updateRow').hidden = !update.available;
  byId('updateAvail').textContent = update.available ? `${update.available} is available` : '';
  const desc = byId('updateDesc');
  desc.className = 'row-desc';
  if (!update.canInstall) {
    desc.textContent = 'Opens the release page in a new tab.';
  } else if (install.state === 'downloading') {
    desc.textContent = install.percent == null ? 'Downloading and verifying the update…'
      : `Downloading and verifying the update… ${install.percent}%`;
  } else if (install.state === 'restarting') {
    desc.textContent = 'Verified. Manul is closing to install the update and will reopen.';
  } else if (install.state === 'failed') {
    desc.textContent = install.error;
    desc.classList.add('err');
  } else {
    desc.textContent = 'Downloads the installer from GitHub, checks it against the published SHA-256, then restarts Manul to install it.';
  }
  const manual = update.manualCheck || { state: 'idle', available: null };
  const checkStatus = byId('checkUpdateStatus');
  checkStatus.className = 'row-desc';
  byId('checkUpdate').disabled = manual.state === 'checking' || busy;
  if (manual.state === 'checking') {
    checkStatus.textContent = 'Checking GitHub…';
  } else if (manual.state === 'failed') {
    checkStatus.textContent = "Couldn't check for updates. Check your connection and try again.";
    checkStatus.classList.add('err');
  } else if (manual.state === 'up-to-date') {
    checkStatus.textContent = "You're up to date.";
    checkStatus.classList.add('ok');
  } else if (manual.state === 'available') {
    checkStatus.textContent = manual.available
      ? `${manual.available} is available — open the release page below to update.`
      : 'A newer version is available — open the release page below to update.';
  } else if (manual.state === 'ready') {
    checkStatus.textContent = manual.available
      ? `${manual.available} is ready to install — confirm below. Manul will close, update, and reopen.`
      : 'An update is ready to install — confirm below. Manul will close, update, and reopen.';
  } else if (busy) {
    checkStatus.textContent = 'Updating… Manul will restart when the download is verified.';
  } else {
    checkStatus.textContent = update.enabled
      ? 'Manul also checks automatically once a day.'
      : 'Automatic checks are off — you can still check manually.';
  }
  byId('installSpin').hidden = !busy;
  byId('cancelInstall').hidden = install.state !== 'downloading';
  byId('installUpdate').hidden = !update.canInstall || busy;
  byId('installUpdate').textContent = install.state === 'failed' ? 'Try again' : 'Download & restart to update';
  if (!update.canInstall || busy) byId('confirmRow').hidden = true;
  else if (update.focus) showConfirm();
  if (update.focus) byId('s-about').scrollIntoView({ block: 'start' });
}

function showConfirm() {
  const { available, impact } = state.update;
  byId('confirmTitle').textContent = `Close Manul and install ${available}?`;
  const notes = ['Manul will close, update, and reopen with your tabs.'];
  if (impact.privateWindows) notes.push(`${plural(impact.privateWindows, 'private window', 'private windows')} will close and ${impact.privateWindows === 1 ? 'its' : 'their'} tabs will not be saved.`);
  if (impact.downloads) notes.push(`${plural(impact.downloads, 'download', 'downloads')} in progress will be interrupted.`);
  byId('confirmDesc').textContent = notes.join(' ');
  byId('confirmRow').hidden = false;
  byId('confirmYes').focus();
}

function showTheme(key) {
  const radio = themeRadios.find((candidate) => candidate.value === key);
  if (radio) radio.checked = true;
}

function render(next) {
  state = next;
  showTheme(state.theme);
  if (document.documentElement.dataset.theme !== state.theme) applyTheme(state.theme);
  document.querySelector(`input[name="startup"][value="${state.startup}"]`).checked = true;
  // Keep the Custom row open while its address is still being typed.
  const editingCustom = engine.value === 'custom' &&
    (document.activeElement === customUrl || !customValid);
  if (!editingCustom) engine.value = state.search;
  customField.hidden = !editingCustom && state.search !== 'custom';
  if (state.search === 'custom' && !editingCustom) {
    customUrl.value = state.custom;
    customValid = true;
    setHint(CUSTOM_HINT);
  }
  renderSearchDesc();
  sleepAfter.value = String(state.sleep);
  syncDiscardChoices();
  discardAfter.value = String(state.discard);
  renderLists(state.lists);
  byId('downloadPath').textContent = state.downloadDir || state.defaultDownloadDir || 'Windows Downloads folder';
  byId('downloadPath').title = byId('downloadPath').textContent;
  byId('resetFolder').hidden = !state.downloadDir;
  askDownload.checked = state.askDownload;
  trustedScriptlets.checked = state.trustedScriptlets;
  smartscreen.checked = state.smartscreen !== false;
  rememberSearches.checked = state.rememberSearches !== false;
  updateCheck.checked = state.updateCheck;
  newtabMotion.checked = state.newtabMotion !== false;
  verticalTabs.checked = state.verticalTabs === true;
  renderUpdate(state.update);
  byId('aboutVersion').textContent = 'Manul ' + state.about.version;
  byId('aboutRuntime').textContent = state.about.runtime || 'Not found';
  byId('aboutProfile').textContent = state.about.profile;
  byId('aboutProfile').title = state.about.profile;
}

async function load() {
  render(await request('settings.get'));
}

// Current form values; a custom engine whose address is not valid yet keeps
// the last saved search settings so other changes still save.
function form(overrides = {}) {
  const useCustom = engine.value === 'custom' && customValid;
  const keepSaved = engine.value === 'custom' && !customValid;
  return {
    startup: document.querySelector('input[name="startup"]:checked').value,
    search: keepSaved ? state.search : engine.value,
    custom: keepSaved ? state.custom : (useCustom ? customUrl.value.trim() : ''),
    sleep: Number(sleepAfter.value),
    discard: Number(discardAfter.value),
    downloadDir: state.downloadDir,
    askDownload: askDownload.checked,
    trustedScriptlets: trustedScriptlets.checked,
    smartscreen: smartscreen.checked,
    rememberSearches: rememberSearches.checked,
    updateCheck: updateCheck.checked,
    ...overrides,
  };
}

// Saves run one at a time so a quick second change never races the first.
function save(overrides) {
  saveQueue = saveQueue.then(async () => {
    try {
      render(await request('settings.set', form(overrides)));
      notify('Saved');
    } catch (error) {
      notify(error.message, true);
      await load().catch(() => {});
    }
  });
  return saveQueue;
}

for (const radio of document.querySelectorAll('input[name="startup"]')) {
  radio.addEventListener('change', () => save());
}

engine.addEventListener('change', () => {
  const custom = engine.value === 'custom';
  customField.hidden = !custom;
  renderSearchDesc();
  if (custom) {
    customUrl.focus();
    if (customUrl.value) validateCustom();
    else setHint(CUSTOM_HINT);
    return;
  }
  save();
});

async function validateCustom() {
  const template = customUrl.value.trim();
  if (!template) {
    customValid = false;
    setHint(CUSTOM_HINT);
    return;
  }
  try {
    const { error } = await request('settings.validateSearch', { template });
    if (template !== customUrl.value.trim()) return;
    customValid = !error;
    setHint(error || 'Looks good. Saving…', error ? 'err' : 'ok');
    renderSearchDesc();
    if (!error) {
      await save();
      setHint(CUSTOM_HINT);
    }
  } catch (error) {
    notify(error.message, true);
  }
}

customUrl.addEventListener('input', () => {
  customValid = false;
  clearTimeout(customTimer);
  customTimer = setTimeout(validateCustom, 250);
});

sleepAfter.addEventListener('change', () => {
  syncDiscardChoices();
  save();
});
discardAfter.addEventListener('change', () => save());
askDownload.addEventListener('change', () => save());
trustedScriptlets.addEventListener('change', () => save());
smartscreen.addEventListener('change', () => save());
rememberSearches.addEventListener('change', () => save());
byId('clearSearches').addEventListener('click', () => run(async () => {
  await request('settings.clearSearches');
  notify('Recent searches cleared.');
}));
updateCheck.addEventListener('change', () => save());
byId('openRelease').addEventListener('click', () => run(() => request('settings.openRelease')));
byId('checkUpdate').addEventListener('click', () => run(async () => {
  render(await request('settings.checkForUpdates'));
}));
byId('installUpdate').addEventListener('click', () => run(async () => {
  await load(); // fresh private-window and download counts
  if (state.update.canInstall) showConfirm();
}));
byId('confirmNo').addEventListener('click', () => { byId('confirmRow').hidden = true; });
byId('confirmYes').addEventListener('click', () => run(async () => {
  byId('confirmRow').hidden = true;
  render(await request('settings.installUpdate'));
}));
byId('cancelInstall').addEventListener('click', () => run(() => request('settings.cancelUpdate')));

byId('pickFolder').addEventListener('click', () => run(async () => {
  const { path } = await request('settings.pickFolder');
  if (path) await save({ downloadDir: path });
}));
byId('resetFolder').addEventListener('click', () => save({ downloadDir: null }));
byId('openProfile').addEventListener('click', () => run(() => request('settings.openProfile')));

updateButton.addEventListener('click', () => run(async () => {
  sawUpdate = true;
  renderLists({ ...state.lists, updating: true, failed: false });
  const { updating: started } = await request('settings.updateLists');
  if (!started) await load();
}));

// The app pushes a change notice after settings are saved or lists are updated.
// v0.1.7 Appearance: switch at once, persist, and roll back if Manul refuses.
let themeQueue = Promise.resolve();
for (const radio of themeRadios) {
  radio.addEventListener('change', () => {
    const key = radio.value;
    const previous = state?.theme || document.documentElement.dataset.theme || 'manul';
    applyTheme(key);
    themeQueue = themeQueue.then(async () => {
      try {
        await request('settings.setTheme', { theme: key });
        if (state) state.theme = key;
      } catch (error) {
        applyTheme(previous);
        showTheme(previous);
        notify(error.message, true);
      }
    });
  });
}
document.addEventListener('manul-theme', ({ detail }) => {
  showTheme(detail);
  if (state) state.theme = detail;
});

// v0.1.8 Animated new tab: optimistic, rolled back if Manul refuses.
let motionQueue = Promise.resolve();
newtabMotion.addEventListener('change', () => {
  const on = newtabMotion.checked;
  const previous = state ? state.newtabMotion !== false : !on;
  motionQueue = motionQueue.then(async () => {
    try {
      const result = await request('settings.setNewtabMotion', { on });
      if (state) state.newtabMotion = Boolean(result?.newtabMotion);
      newtabMotion.checked = state ? state.newtabMotion : on;
    } catch (error) {
      newtabMotion.checked = previous;
      notify(error.message, true);
    }
  });
});
document.addEventListener('manul-motion', ({ detail }) => {
  newtabMotion.checked = detail;
  if (state) state.newtabMotion = detail;
});
// v0.2.0 Vertical tabs: optimistic, rolled back if Manul refuses.
let verticalQueue = Promise.resolve();
verticalTabs.addEventListener('change', () => {
  const on = verticalTabs.checked;
  const previous = state ? state.verticalTabs === true : !on;
  verticalQueue = verticalQueue.then(async () => {
    try {
      const result = await request('settings.setVerticalTabs', { on });
      if (state) state.verticalTabs = Boolean(result?.verticalTabs);
      verticalTabs.checked = state ? state.verticalTabs : on;
    } catch (error) {
      verticalTabs.checked = previous;
      notify(error.message, true);
    }
  });
});

// The row stays enabled when Windows animation effects are off; it says why the page is still.
const showStill = () => { byId('newtabMotionStill').hidden = !stillQuery.matches; };
stillQuery.addEventListener('change', showStill);
showStill();

listeners.add(load);

// Scroll-spy for the section nav.
const navButtons = [...document.querySelectorAll('#settingsNav [data-target]')];
const reduceMotion = matchMedia('(prefers-reduced-motion: reduce)');
for (const button of navButtons) {
  button.addEventListener('click', () => {
    byId(button.dataset.target).scrollIntoView({ behavior: reduceMotion.matches ? 'auto' : 'smooth', block: 'start' });
  });
}
const visible = new Map();
const spy = new IntersectionObserver((entries) => {
  for (const entry of entries) visible.set(entry.target.id, entry.isIntersecting ? entry.intersectionRatio : 0);
  const [top] = [...visible].sort((a, b) => b[1] - a[1]);
  if (!top || top[1] === 0) return;
  for (const button of navButtons) button.classList.toggle('active', button.dataset.target === top[0]);
}, { root: byId('viewport'), threshold: [0, 0.25, 0.5, 0.75, 1] });
for (const button of navButtons) spy.observe(byId(button.dataset.target));

run(load);
