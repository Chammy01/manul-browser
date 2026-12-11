'use strict';

/* Reader view page (manul://reader).
 *
 * The sanitizer below is a set of pure functions over a DOM-like tree
 * (nodeType/tagName/attributes/childNodes and createElement/createTextNode),
 * so the same code runs in the browser against an inert DOMParser document
 * and under node against the test harness in reader.test.cjs. Nothing in
 * the sanitizer section touches window/document at load time.
 *
 * Policy: allowlist elements/attributes only. Links and images must resolve
 * to http/https against the source page. Images are placeholders while the
 * tab's Rust-side flag says they are blocked.
 */

const READER_MAX_HTML_CHARS = 2097152;
const READER_MAX_NODES = 20000;
const READER_MAX_DEPTH = 100;
const READER_FONT_SIZES = [16, 18, 20, 22, 24];
const READER_INTERNAL_ORIGIN = 'https://manul.localhost';

const READER_ALLOWED_TAGS = new Set([
  'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'p', 'br', 'hr', 'ul', 'ol', 'li',
  'blockquote', 'pre', 'code', 'em', 'strong', 'b', 'i', 'u', 's', 'sub',
  'sup', 'a', 'img', 'figure', 'figcaption', 'table', 'thead', 'tbody',
  'tfoot', 'tr', 'th', 'td', 'caption', 'div', 'span',
]);

/* Removed together with their whole subtree. */
const READER_DROP_TAGS = new Set([
  'script', 'style', 'iframe', 'object', 'embed', 'form', 'input', 'button',
  'select', 'textarea', 'option', 'optgroup', 'svg', 'math', 'link', 'meta',
  'base', 'template', 'noscript', 'frame', 'frameset', 'applet', 'video',
  'audio', 'source', 'track', 'canvas', 'map', 'area', 'portal', 'title',
  'head', 'body', 'html', 'picture',
]);

/* Resolve `value` against `baseUrl`; keep only http/https. Readability may
 * already have absolutized relative URLs against this page's own (internal)
 * origin when the inert document carried no usable base: those are repaired
 * back onto the source page before the scheme check. */
function resolveHttpUrl(value, baseUrl) {
  if (typeof value !== 'string') return null;
  const cleaned = value.replace(/^[\u0000-\u0020]+/, '').replace(/[\t\n\r]/g, '');
  if (!cleaned) return null;
  try {
    let url = new URL(cleaned, baseUrl);
    if (url.origin === READER_INTERNAL_ORIGIN) {
      url = new URL(url.pathname + url.search + url.hash, baseUrl);
    }
    return url.protocol === 'http:' || url.protocol === 'https:' ? url.href : null;
  } catch {
    return null;
  }
}

function readerSpanValue(raw) {
  if (raw == null || !/^\d{1,3}$/.test(raw)) return null;
  const n = Number.parseInt(raw, 10);
  return n >= 1 && n <= 100 ? String(n) : null;
}

function stripAllAttributes(node) {
  while (node.attributes && node.attributes.length > 0) {
    node.removeAttribute(node.attributes[0].name);
  }
}

function removeNode(parent, node) {
  (node.parentNode || parent).removeChild(node);
}

/* Sanitize the children of `root` in place. `dom` supplies createElement /
 * createTextNode (the live document in the browser, the shim in tests).
 * Returns { overflow, blockedImages }: overflow means node/depth caps were
 * hit and the caller must show its "too large" state instead of rendering. */
function sanitizeTree(root, dom, options) {
  const state = { count: 0, blockedImages: 0, overflow: false };
  const baseUrl = options.baseUrl;
  const allowImages = Boolean(options.allowImages);

  function processChildren(parent, depth) {
    const children = Array.prototype.slice.call(parent.childNodes);
    for (const child of children) {
      if (state.overflow) return;
      processNode(child, parent, depth);
    }
  }

  function processNode(node, parent, depth) {
    state.count += 1;
    if (state.count > READER_MAX_NODES) {
      state.overflow = true;
      return;
    }
    if (node.nodeType === 3) return; // text nodes are inert
    if (node.nodeType !== 1 || depth > READER_MAX_DEPTH) {
      removeNode(parent, node); // comments and anything non-element/text
      return;
    }
    const tag = (node.tagName || '').toLowerCase();
    if (READER_DROP_TAGS.has(tag)) {
      removeNode(parent, node);
      return;
    }

    const href = tag === 'a' ? node.getAttribute('href') : null;
    const title = node.getAttribute('title');
    const alt = node.getAttribute('alt');
    const colspan = node.getAttribute('colspan');
    const rowspan = node.getAttribute('rowspan');

    processChildren(node, depth + 1);
    if (state.overflow) return;

    if (tag === 'img') {
      const src = allowImages ? resolveHttpUrl(node.getAttribute('src'), baseUrl) : null;
      if (!src) {
        state.blockedImages += 1;
        const placeholder = dom.createElement('span');
        placeholder.setAttribute('data-reader-image-blocked', 'true');
        placeholder.appendChild(
          dom.createTextNode('Image blocked' + (alt ? ': ' + alt : ''))
        );
        parent.replaceChild(placeholder, node);
        return;
      }
      stripAllAttributes(node);
      node.setAttribute('src', src);
      if (alt != null) node.setAttribute('alt', alt);
      if (title != null) node.setAttribute('title', title);
      return;
    }

    if (!READER_ALLOWED_TAGS.has(tag)) {
      // Harmless but unlisted container (section, article, …): keep the
      // children, drop only the tag itself.
      while (node.firstChild) {
        parent.insertBefore(node.firstChild, node);
      }
      removeNode(parent, node);
      return;
    }

    stripAllAttributes(node);
    if (tag === 'a') {
      const resolved = resolveHttpUrl(href, baseUrl);
      if (resolved) node.setAttribute('href', resolved);
      if (title != null) node.setAttribute('title', title);
      node.setAttribute('rel', 'noopener noreferrer');
    } else if (tag === 'th' || tag === 'td') {
      const col = readerSpanValue(colspan);
      if (col) node.setAttribute('colspan', col);
      const row = readerSpanValue(rowspan);
      if (row) node.setAttribute('rowspan', row);
    }
  }

  processChildren(root, 0);
  return state;
}

if (typeof module !== 'undefined' && module.exports) {
  module.exports = {
    sanitizeTree,
    resolveHttpUrl,
    READER_ALLOWED_TAGS,
    READER_DROP_TAGS,
    READER_MAX_NODES,
    READER_MAX_DEPTH,
  };
}

/* ---- Browser page wiring (skipped under node) ---- */

if (typeof window !== 'undefined' && typeof document !== 'undefined') {
  const READER_SCROLL_KEY = 'manul-reader-scroll';

  function readerEl(id) {
    return document.getElementById(id);
  }

  function validSourceUrl(value, fallback) {
    const base = 'https://example.invalid/';
    return resolveHttpUrl(value, base) || resolveHttpUrl(fallback, base);
  }

  function applyPrefs(prefs, shell) {
    shell.dataset.readerTheme = prefs.theme;
    shell.dataset.readerFont = prefs.font;
    shell.dataset.readerWidth = prefs.width;
    shell.style.setProperty(
      '--reader-font-size',
      READER_FONT_SIZES[prefs.font_step] + 'px'
    );
    readerEl('widthSelect').value = prefs.width;
    readerEl('fontSelect').value = prefs.font;
    readerEl('themeSelect').value = prefs.theme;
    readerEl('fontStepLabel').textContent = READER_FONT_SIZES[prefs.font_step] + 'px';
  }

  async function initReader() {
    const shell = readerEl('readerShell');
    const params = new URLSearchParams(location.search);
    const urlSource = validSourceUrl(params.get('src'), null);
    let sourceUrl = urlSource;
    let prefs = { font_step: 2, width: 'medium', font: 'serif', theme: 'follow' };

    function showError(kind) {
      readerEl('readerLoading').hidden = true;
      readerEl('readerMain').hidden = true;
      const text = readerEl('errorText');
      if (kind === 'too_large') {
        readerEl('errorTitle').textContent = 'This page is too large for Reader view';
        text.textContent =
          'Manul stopped before reading the page so it could not slow the browser down. The original page is unchanged.';
      } else {
        readerEl('errorTitle').textContent = 'No readable article on this page';
        text.textContent =
          'Manul could not find an article to read here. The original page is unchanged.';
      }
      readerEl('readerError').hidden = false;
    }

    async function exitReader() {
      try {
        if (typeof request === 'function') {
          await request('reader.exit', null);
          return; // Rust navigates this tab back to the source page
        }
      } catch {
        /* fall through to the direct navigation below */
      }
      const back = validSourceUrl(sourceUrl, urlSource);
      if (back) location.href = back;
    }

    readerEl('exitButton').addEventListener('click', () => void exitReader());
    readerEl('errorBackButton').addEventListener('click', () => void exitReader());

    let data;
    try {
      data = await request('reader.get', null);
    } catch {
      showError('unavailable');
      return;
    }
    sourceUrl = validSourceUrl(data.sourceUrl, sourceUrl) || sourceUrl;
    if (data.prefs && typeof data.prefs === 'object') {
      prefs = {
        font_step:
          Number.isInteger(data.prefs.font_step) &&
          data.prefs.font_step >= 0 &&
          data.prefs.font_step < READER_FONT_SIZES.length
            ? data.prefs.font_step
            : 2,
        width: ['narrow', 'medium', 'wide'].includes(data.prefs.width)
          ? data.prefs.width
          : prefs.width,
        font: ['serif', 'sans'].includes(data.prefs.font) ? data.prefs.font : prefs.font,
        theme: ['follow', 'light', 'sepia', 'dark'].includes(data.prefs.theme)
          ? data.prefs.theme
          : prefs.theme,
      };
    }
    applyPrefs(prefs, shell);

    async function persistPrefs(next) {
      prefs = next;
      applyPrefs(prefs, shell);
      try {
        await request('reader.setPrefs', { prefs });
      } catch {
        /* live display already applied; the next change retries */
      }
    }

    readerEl('fontSmaller').addEventListener('click', () =>
      void persistPrefs({ ...prefs, font_step: Math.max(0, prefs.font_step - 1) })
    );
    readerEl('fontLarger').addEventListener('click', () =>
      void persistPrefs({
        ...prefs,
        font_step: Math.min(READER_FONT_SIZES.length - 1, prefs.font_step + 1),
      })
    );
    readerEl('widthSelect').addEventListener('change', (event) =>
      void persistPrefs({ ...prefs, width: event.target.value })
    );
    readerEl('fontSelect').addEventListener('change', (event) =>
      void persistPrefs({ ...prefs, font: event.target.value })
    );
    readerEl('themeSelect').addEventListener('change', (event) =>
      void persistPrefs({ ...prefs, theme: event.target.value })
    );

    if (!sourceUrl || data.status === 'too_large') {
      showError(data.status === 'too_large' ? 'too_large' : 'unavailable');
      return;
    }
    if (data.status !== 'ready' || typeof data.html !== 'string') {
      showError('unavailable');
      return;
    }
    if (data.html.length > READER_MAX_HTML_CHARS) {
      showError('too_large');
      return;
    }

    let article = null;
    try {
      const parsed = new DOMParser().parseFromString(data.html, 'text/html');
      if (parsed.getElementsByTagName('*').length > READER_MAX_NODES) {
        showError('too_large');
        return;
      }
      // Give Readability the source page as its base so relative links and
      // images absolutize against the article, not this internal page.
      try {
        const base = parsed.createElement('base');
        base.setAttribute('href', sourceUrl);
        (parsed.head || parsed.documentElement).appendChild(base);
      } catch {
        /* the sanitizer repairs internal-origin URLs regardless */
      }
      article = new Readability(parsed).parse();
    } catch {
      article = null;
    }
    if (!article || !article.content || article.content.trim().length < 10) {
      showError('unavailable');
      return;
    }

    const fresh = new DOMParser().parseFromString(article.content, 'text/html');
    const state = sanitizeTree(fresh.body, document, {
      baseUrl: sourceUrl,
      allowImages: Boolean(data.imagesAllowed),
    });
    if (state.overflow) {
      showError('too_large');
      return;
    }

    const host = sourceHost(sourceUrl);
    const container = readerEl('articleContent');
    while (fresh.body.firstChild) {
      const node = fresh.body.firstChild;
      fresh.body.removeChild(node);
      container.appendChild(document.importNode(node, true));
    }
    readerEl('articleTitle').textContent = article.title || host;
    const byline = readerEl('articleByline');
    if (article.byline) {
      byline.textContent = article.byline;
      byline.hidden = false;
    }
    readerEl('articleSite').textContent = article.siteName || host;
    const words = (article.textContent || '')
      .trim()
      .split(/\s+/)
      .filter(Boolean).length;
    readerEl('articleReadTime').textContent =
      Math.max(1, Math.round(words / 200)) + ' min read';
    document.title = (article.title || 'Reader view') + ' — Reader view';

    const loadButton = readerEl('loadImagesButton');
    loadButton.hidden = Boolean(data.imagesAllowed) || state.blockedImages === 0;
    loadButton.addEventListener('click', async () => {
      try {
        sessionStorage.setItem(READER_SCROLL_KEY, String(window.scrollY));
      } catch {
        /* reload still works without the scroll restore */
      }
      try {
        await request('reader.loadImages', null);
      } catch {
        /* the button stays; nothing was loaded */
      }
    });

    readerEl('readerLoading').hidden = true;
    readerEl('readerMain').hidden = false;
    try {
      const saved = sessionStorage.getItem(READER_SCROLL_KEY);
      if (saved !== null) {
        sessionStorage.removeItem(READER_SCROLL_KEY);
        const y = Number.parseFloat(saved);
        if (Number.isFinite(y) && y > 0) window.scrollTo(0, y);
      }
    } catch {
      /* storage unavailable: start at the top */
    }
  }

  function sourceHost(sourceUrl) {
    try {
      return new URL(sourceUrl).hostname || sourceUrl;
    } catch {
      return sourceUrl || '';
    }
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', () => void initReader());
  } else {
    void initReader();
  }
}
