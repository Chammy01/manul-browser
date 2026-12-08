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
  let typedField;
  const scan = () => {
    if (seenAt !== location.href && password(document)) {
      seenAt = location.href;
      send(null);
    }
  };
  const observe = () => {
    scan();
    new MutationObserver(scan).observe(document, {
      subtree: true, childList: true, attributes: true,
      attributeFilter: ['type', 'hidden', 'style', 'class', 'disabled', 'readonly'],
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
