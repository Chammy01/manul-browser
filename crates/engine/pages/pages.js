'use strict';

const byId = (id) => document.getElementById(id);
const requests = new Map();
const listeners = new Set();
const bridge = window.chrome?.webview;
let requestNumber = 0;
const documentId = crypto.randomUUID();

bridge?.addEventListener('message', ({ data }) => {
  if (typeof data.theme === 'string' || typeof data.motion === 'boolean') {
    if (typeof data.theme === 'string') applyTheme(data.theme);
    if (typeof data.motion === 'boolean') applyMotion(data.motion);
    return;
  }
  if (data.changed === document.body.dataset.page) {
    listeners.forEach((refresh) => run(refresh));
    return;
  }
  const pending = requests.get(data.id);
  if (!pending) return;
  clearTimeout(pending.timeout);
  requests.delete(data.id);
  if (data.ok) pending.resolve(data.data);
  else pending.reject(new Error(data.error));
});

// v0.1.7: switch the page to another theme without a reload. theme.css holds
// every theme; marks tagged data-theme-mark follow the active one.
function applyTheme(key) {
  if (!/^[a-z]+$/.test(key)) return;
  document.documentElement.dataset.theme = key;
  document.querySelectorAll('img[data-theme-mark]').forEach((img) => {
    img.src = '/marks/' + key + '.svg';
  });
  document.dispatchEvent(new CustomEvent('manul-theme', { detail: key }));
}

// v0.1.8: the Animated new tab setting. The server stamps data-motion; a
// missing attribute means on.
function applyMotion(on) {
  document.documentElement.dataset.motion = on ? 'on' : 'off';
  document.dispatchEvent(new CustomEvent('manul-motion', { detail: on }));
}

function request(type, payload, timeoutMs = 60000) {
  return new Promise((resolve, reject) => {
    if (!bridge) {
      reject(new Error('This page needs to run inside Manul.'));
      return;
    }
    const id = documentId + '-' + ++requestNumber;
    const timeout = timeoutMs === null ? undefined : setTimeout(() => {
      requests.delete(id);
      reject(new Error('Manul did not respond.'));
    }, timeoutMs);
    requests.set(id, { resolve, reject, timeout });
    bridge.postMessage(JSON.stringify({ id, type, payload }));
  });
}

let statusTimer;
function showStatus(message, isError = false) {
  byId('toastText').textContent = message;
  const toast = byId('toast');
  toast.classList.toggle('error', isError);
  toast.classList.add('visible');
  clearTimeout(statusTimer);
  statusTimer = setTimeout(() => toast.classList.remove('visible'), 4500);
}

async function run(action) {
  try {
    await action();
  } catch (error) {
    showStatus(error.message, true);
  }
}

function esc(value) {
  return String(value).replace(/[&<>"']/g, (char) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  })[char]);
}

function host(url) {
  try {
    return new URL(url).hostname || 'Local file';
  } catch {
    return '';
  }
}

function badge(label) {
  const colors = ['--brand-teal', '--brand-blue', '--brand-lavender'].map((token) => [
    `var(${token})`,
    `color-mix(in srgb, var(${token}) 15%, transparent)`,
  ]);
  const code = label.replace(/^www\./i, '').codePointAt(0) || 0;
  const [color, background] = colors[code % colors.length];
  return { color, background, letter: String.fromCodePoint(code || 63).toUpperCase() };
}

function navigate(event, url) {
  if (event.type === 'auxclick' && event.button !== 1) return;
  event.preventDefault();
  const newTab = Boolean(event.ctrlKey || event.metaKey || event.shiftKey || event.button === 1);
  run(() => request('navigate', { url, new_tab: newTab }));
}

function bytes(size) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit++;
  }
  return Math.round(size * 10) / 10 + ' ' + units[unit];
}

// M7 contract: real favicons on manul:// pages (W1 implements; frozen API).
// Mark any letter-badge element with data-favicon-host="<host>" and call
// applyFavicons(container) after rendering. W1 batches the hosts into one
// `favicons.get` request and adds <img class="favicon"> (data: PNG) inside
// each marked element; elements without a favicon keep their letter.
async function applyFavicons(root) {
  const badges = [...root.querySelectorAll('[data-favicon-host]')];
  const hosts = [...new Set(badges.map((badge) => badge.dataset.faviconHost).filter(Boolean))].slice(0, 200);
  if (hosts.length === 0) return;
  const icons = await request('favicons.get', { hosts });
  await Promise.all(badges.map(async (badge) => {
    const host = badge.dataset.faviconHost;
    const previous = badge.querySelector('img.favicon');
    const src = Object.hasOwn(icons, host) ? icons[host] : null;
    if (previous?.getAttribute('src') === src) return;
    if (!src?.startsWith('data:image/png;base64,')) {
      previous?.remove();
      return;
    }
    const img = new Image();
    img.className = 'favicon';
    img.alt = '';
    img.src = src;
    try {
      await img.decode();
    } catch {
      return;
    }
    if (!root.contains(badge) || badge.dataset.faviconHost !== host) return;
    if (previous?.parentNode === badge) previous.replaceWith(img);
    else if (!badge.querySelector('img.favicon')) badge.append(img);
  }));
}
