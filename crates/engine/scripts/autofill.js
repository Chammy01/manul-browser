(() => {
  'use strict';
  const hostname = location.hostname.replace(/\.+$/, '');
  if (top !== window || hostname === 'manul.localhost') return;
  if (location.protocol !== 'https:' &&
      !(location.protocol === 'http:' && ['localhost', '127.0.0.1', '[::1]'].includes(hostname))) return;

  const send = (payload) => window.chrome.webview.postMessage('manul|login|' + JSON.stringify(payload));
  const capture = CAPTURE_LOGINS;
  const visible = (input) => !input.disabled && !input.readOnly &&
    input.checkVisibility({checkOpacity: true, checkVisibilityCSS: true});
  const password = (scope, filling = false) => [...scope.querySelectorAll('input[type=password]')]
    .filter(visible)
    .sort((a, b) => Number(b.autocomplete === 'current-password') -
                    Number(a.autocomplete === 'current-password'))
    .find((input) => !filling || input.autocomplete !== 'new-password');
/* PURE-START */
  // Pure signup/change-password classification over plain descriptors:
  // {type, autocomplete, name, id, visible, disabled, readonly, formId,
  // value, minLength, maxLength}. No DOM here so node can slice this block
  // out between the PURE markers and test it (autofill.test.cjs). `value`
  // is intentionally ignored: a pre-filled field still classifies; the
  // fill step (below) decides whether a field may be overwritten.
  // Rules, per form group (same formId, or the shared no-form group):
  // any `new-password` field qualifies the group and every non-current
  // companion is a target (covers password+confirm pairs); a
  // `current-password` field plus other password fields is a
  // change-password form targeting only the non-current fields; with no
  // current-password field, >=2 visible password fields qualify (covers
  // plain and confirm-named pairs). A lone password field (login) never
  // qualifies. Hidden/disabled/readonly fields are ignored entirely.
  function classifySignup(fields) {
    const list = Array.isArray(fields) ? fields : [];
    const tokens = (field) => String((field && field.autocomplete) || '')
      .toLowerCase().split(/\s+/).filter(Boolean);
    const eligible = (field) => !!field && String(field.type || '').toLowerCase() === 'password' &&
      field.visible !== false && !field.disabled && !field.readonly && !field.readOnly;
    const validLength = (value) =>
      Number.isInteger(value) && value >= 1 && value <= 1024 ? value : null;
    const groups = new Map();
    list.forEach((field, index) => {
      if (!eligible(field)) return;
      const key = field.formId ? String(field.formId) : '';
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(index);
    });
    const targets = [];
    for (const indexes of groups.values()) {
      const picked = indexes.filter((index) => !tokens(list[index]).includes('current-password'));
      const hasCurrent = picked.length !== indexes.length;
      const hasNew = indexes.some((index) => tokens(list[index]).includes('new-password'));
      if (hasNew && picked.length) targets.push(...picked);
      else if (hasCurrent && picked.length) targets.push(...picked);
      else if (!hasCurrent && indexes.length >= 2) targets.push(...picked);
    }
    targets.sort((a, b) => a - b);
    const capped = targets.slice(0, 4);
    let min = null;
    let max = null;
    for (const index of capped) {
      const lo = validLength(list[index].minLength ?? list[index].min_length);
      const hi = validLength(list[index].maxLength ?? list[index].max_length);
      if (lo !== null) min = min === null ? lo : Math.max(min, lo);
      if (hi !== null) max = max === null ? hi : Math.min(max, hi);
    }
    return {signup: capped.length > 0, targets: capped, fields: capped.length, min, max};
  }
/* PURE-END */
  function username(field) {
    const scope = field.form || field.closest('[role=form]') || document;
    const fields = scope instanceof HTMLFormElement ? [...scope.elements] : [...scope.querySelectorAll('input')];
    const candidates = fields.slice(0, fields.indexOf(field)).filter((input) =>
      input instanceof HTMLInputElement && ['text', 'email', 'tel'].includes(input.type) &&
      input.autocomplete !== 'one-time-code' && visible(input));
    return candidates.findLast((input) => input.autocomplete.split(' ').includes('username')) ??
      candidates.at(-1);
  }
  function fill(user, secret) {
    const field = password(document, true);
    if (!field) return;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    const userField = username(field);
    const update = (input, value) => {
      setter.call(input, value);
      input.dispatchEvent(new Event('input', {bubbles: true}));
      input.dispatchEvent(new Event('change', {bubbles: true}));
    };
    if (userField) update(userField, user);
    update(field, secret);
  }
  Object.defineProperty(window, '__manulFillLogin', {value: fill});

  let seenAt;
  let seenSignup;
  let typedField;
  const passwordInputs = () => [...document.querySelectorAll('input[type=password]')];
  // Live DOM -> plain descriptors for classifySignup. `value` records
  // only emptiness, never the field's content.
  const descriptors = (inputs) => {
    const forms = new Map();
    return inputs.map((input) => {
      let formId = '';
      if (input.form) {
        if (!forms.has(input.form)) forms.set(input.form, 'f' + forms.size);
        formId = forms.get(input.form);
      }
      return {
        type: input.type || '', autocomplete: input.autocomplete || '',
        name: input.name || '', id: input.id || '', visible: visible(input),
        disabled: !!input.disabled, readonly: !!input.readOnly, formId,
        value: input.value ? 'x' : '',
        minLength: typeof input.minLength === 'number' ? input.minLength : null,
        maxLength: typeof input.maxLength === 'number' ? input.maxLength : null,
      };
    });
  };
  const scanSignup = () => {
    const inputs = passwordInputs();
    if (!inputs.length) return;
    const result = classifySignup(descriptors(inputs));
    if (!result.signup) return;
    const signature = [location.href, result.targets.join(','), result.fields,
      result.min, result.max].join('|');
    if (signature === seenSignup) return;
    seenSignup = signature;
    window.chrome.webview.postMessage('manul|signup|' +
      JSON.stringify({f: result.fields, min: result.min, max: result.max}));
  };
  // Fields this script filled itself: a retry may replace only these,
  // never text the user typed. The WeakSet holds elements, not secrets;
  // the secret lives only in this call's frame.
  const filledByUs = new WeakSet();
  function fillNewPassword(secret) {
    const reply = (status) => window.chrome.webview.postMessage(
      'manul|signup-result|' + JSON.stringify({s: status}));
    if (typeof secret !== 'string' || !secret) {
      reply('nofield');
      return;
    }
    const inputs = passwordInputs();
    const result = classifySignup(descriptors(inputs));
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    const filled = [];
    for (const index of result.targets) {
      const input = inputs[index];
      if (!input) continue;
      if ((input.autocomplete || '').toLowerCase().split(/\s+/).includes('current-password')) {
        continue;
      }
      if (input.value && !filledByUs.has(input)) continue;
      setter.call(input, secret);
      input.dispatchEvent(new Event('input', {bubbles: true}));
      input.dispatchEvent(new Event('change', {bubbles: true}));
      filledByUs.add(input);
      filled.push(input);
    }
    if (!filled.length) {
      reply('nofield');
      return;
    }
    const valid = filled.every((input) => {
      try {
        return input.checkValidity();
      } catch {
        return false;
      }
    });
    reply(valid ? 'filled' : 'invalid');
  }
  Object.defineProperty(window, '__manulFillNewPassword', {value: fillNewPassword});

  const scan = () => {
    if (seenAt !== location.href && password(document)) {
      seenAt = location.href;
      send(null);
    }
    scanSignup();
  };
  const observe = () => {
    scan();
    new MutationObserver(scan).observe(document, {
      subtree: true, childList: true, attributes: true,
      attributeFilter: ['type', 'hidden', 'style', 'class', 'disabled', 'readonly',
        'autocomplete', 'minlength', 'maxlength'],
    });
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', observe, {once: true});
  else observe();
  window.navigation?.addEventListener('currententrychange', scan);

  if (!capture) return;
  // A click can also trigger the native submit event for the same field.
  const submitted = new WeakSet();
  function submit(field) {
    if (!field?.value || field.value.length > 4096) return;
    const attempt = field.form || field.closest('[role=form]') || field;
    if (submitted.has(attempt)) return;
    const user = username(field)?.value ?? '';
    if (user.length > 4096) return;
    submitted.add(attempt);
    typedField = undefined;
    send([user, field.value]);
  }
  document.addEventListener('submit', (event) => {
    if (event.isTrusted && event.target instanceof HTMLFormElement) submit(password(event.target));
  }, true);
  document.addEventListener('input', (event) => {
    if (event.isTrusted && event.target instanceof HTMLInputElement && event.target.type === 'password') {
      typedField = event.target;
      submitted.delete(typedField.form || typedField.closest('[role=form]') || typedField);
    }
  }, true);
  document.addEventListener('click', (event) => {
    if (!event.isTrusted || !typedField?.isConnected || !(event.target instanceof Element)) return;
    const button = event.target.closest('button, input[type=submit], input[type=button], [role=button]');
    if (!button || button.matches(':disabled')) return;
    const label = [button.id, button.getAttribute('name'), button.getAttribute('aria-label'),
      button.value, button.textContent].join(' ');
    const form = button.form || button.closest('form');
    const submitButton = (form && button.type === 'submit') || button.matches('[type=submit]');
    if ((submitButton || /submit|log[\s_-]*in|sign[\s_-]*in/i.test(label)) &&
        (!typedField.form || typedField.form === form)) {
      submit(typedField);
    }
  }, true);
  window.navigation?.addEventListener('navigate', (event) => {
    if (typedField && event.destination.sameDocument &&
        new URL(event.destination.url).pathname !== location.pathname) submit(typedField);
  });
})();
