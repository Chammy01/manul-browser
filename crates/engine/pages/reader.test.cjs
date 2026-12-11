/* Node sanitizer suite for reader.js (run directly: `node reader.test.cjs`).
 * A small purpose-built DOM + HTML parser stands in for the browser so the
 * pure sanitizer functions can be exercised against hostile fixtures
 * without a browser or a DOM dependency. A Rust test in reader.rs runs
 * this file when node is available and skips otherwise. */
'use strict';

const { sanitizeTree, resolveHttpUrl, READER_MAX_NODES } = require('./reader.js');

class MiniNode {
  constructor(nodeType) {
    this.nodeType = nodeType;
    this.childNodes = [];
    this.parentNode = null;
  }
  get firstChild() {
    return this.childNodes[0] || null;
  }
  appendChild(child) {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.childNodes.push(child);
    return child;
  }
  insertBefore(child, ref) {
    if (child.parentNode) child.parentNode.removeChild(child);
    const at = this.childNodes.indexOf(ref);
    child.parentNode = this;
    if (at < 0) this.childNodes.push(child);
    else this.childNodes.splice(at, 0, child);
    return child;
  }
  removeChild(child) {
    const at = this.childNodes.indexOf(child);
    if (at >= 0) {
      this.childNodes.splice(at, 1);
      child.parentNode = null;
    }
    return child;
  }
  replaceChild(next, prev) {
    const at = this.childNodes.indexOf(prev);
    if (next.parentNode) next.parentNode.removeChild(next);
    next.parentNode = this;
    if (at >= 0) this.childNodes.splice(at, 1, next);
    else this.childNodes.push(next);
    prev.parentNode = null;
    return prev;
  }
  get textContent() {
    if (this.nodeType === 3) return this.nodeValue;
    return this.childNodes.map((c) => c.textContent).join('');
  }
}

class MiniText extends MiniNode {
  constructor(value) {
    super(3);
    this.nodeValue = value;
  }
}

class MiniComment extends MiniNode {
  constructor(value) {
    super(8);
    this.nodeValue = value;
  }
}

class MiniElement extends MiniNode {
  constructor(tag) {
    super(1);
    this.tagName = tag.toUpperCase();
    this.attributes = [];
  }
  getAttribute(name) {
    const found = this.attributes.find((a) => a.name === name);
    return found ? found.value : null;
  }
  setAttribute(name, value) {
    const found = this.attributes.find((a) => a.name === name);
    if (found) found.value = String(value);
    else this.attributes.push({ name, value: String(value) });
  }
  removeAttribute(name) {
    this.attributes = this.attributes.filter((a) => a.name !== name);
  }
}

const shimDom = {
  createElement: (tag) => new MiniElement(tag),
  createTextNode: (value) => new MiniText(value),
};

const VOID_TAGS = new Set([
  'area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta',
  'source', 'track', 'wbr',
]);
const RAW_TAGS = new Set(['script', 'style']);

function decodeEntities(text) {
  return text
    .replace(/&#x([0-9a-fA-F]+);/g, (_, hex) => String.fromCodePoint(parseInt(hex, 16)))
    .replace(/&#(\d+);/g, (_, dec) => String.fromCodePoint(parseInt(dec, 10)))
    .replace(/&quot;/g, '"')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&amp;/g, '&');
}

function parseAttributes(source) {
  const attrs = [];
  const re = /([^\s=/>]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]*)))?/g;
  let match;
  while ((match = re.exec(source)) !== null) {
    attrs.push({
      name: match[1].toLowerCase(),
      value: decodeEntities(match[2] ?? match[3] ?? match[4] ?? ''),
    });
  }
  return attrs;
}

function parseFragment(html) {
  const root = new MiniElement('body');
  const stack = [root];
  const top = () => stack[stack.length - 1];
  let i = 0;
  while (i < html.length) {
    if (html.startsWith('<!--', i)) {
      const end = html.indexOf('-->', i + 4);
      const stop = end < 0 ? html.length : end;
      top().appendChild(new MiniComment(html.slice(i + 4, stop)));
      i = end < 0 ? html.length : end + 3;
    } else if (html[i] === '<') {
      const end = html.indexOf('>', i);
      if (end < 0) break;
      const inside = html.slice(i + 1, end).trim();
      i = end + 1;
      if (inside.startsWith('/')) {
        const name = inside.slice(1).trim().toLowerCase();
        for (let s = stack.length - 1; s > 0; s--) {
          if (stack[s].tagName.toLowerCase() === name) {
            stack.length = s;
            break;
          }
        }
        continue;
      }
      const selfClosing = inside.endsWith('/');
      const body = selfClosing ? inside.slice(0, -1) : inside;
      const spaceAt = body.search(/\s/);
      const name = (spaceAt < 0 ? body : body.slice(0, spaceAt)).toLowerCase();
      if (!name) continue;
      const element = new MiniElement(name);
      for (const attr of parseAttributes(spaceAt < 0 ? '' : body.slice(spaceAt))) {
        element.setAttribute(attr.name, attr.value);
      }
      top().appendChild(element);
      if (RAW_TAGS.has(name) && !selfClosing) {
        const close = html.toLowerCase().indexOf('</' + name, i);
        const rawEnd = close < 0 ? html.length : close;
        if (rawEnd > i) element.appendChild(new MiniText(html.slice(i, rawEnd)));
        i = rawEnd;
        continue;
      }
      if (!selfClosing && !VOID_TAGS.has(name)) stack.push(element);
    } else {
      const next = html.indexOf('<', i);
      const stop = next < 0 ? html.length : next;
      top().appendChild(new MiniText(decodeEntities(html.slice(i, stop))));
      i = stop;
    }
  }
  return root;
}

function escapeText(value) {
  return String(value).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}
function escapeAttr(value) {
  return escapeText(value).replace(/"/g, '&quot;');
}
function serialize(node) {
  if (node.nodeType === 3) return escapeText(node.nodeValue);
  if (node.nodeType === 8) return '<!--' + node.nodeValue + '-->';
  const tag = node.tagName.toLowerCase();
  const attrs = node.attributes
    .map((a) => ' ' + a.name + '="' + escapeAttr(a.value) + '"')
    .join('');
  if (VOID_TAGS.has(tag)) return '<' + tag + attrs + '>';
  return '<' + tag + attrs + '>' + node.childNodes.map(serialize).join('') + '</' + tag + '>';
}
function serializeChildren(root) {
  return root.childNodes.map(serialize).join('');
}

function sanitize(html, allowImages, baseUrl = 'https://example.com/news/story.html') {
  const root = parseFragment(html);
  const state = sanitizeTree(root, shimDom, { baseUrl, allowImages });
  return { html: serializeChildren(root), state };
}

let passed = 0;
const failures = [];
function check(name, condition) {
  if (condition) passed += 1;
  else failures.push(name);
}
function caseHas(name, input, allowImages, needles, forbidden, baseUrl) {
  const { html } = sanitize(input, allowImages, baseUrl);
  for (const needle of needles) check(name + ' contains: ' + needle, html.includes(needle));
  for (const bad of forbidden) check(name + ' excludes: ' + bad, !html.includes(bad));
  return html;
}

// URL resolution rules.
check('resolve https', resolveHttpUrl('https://a.example/x', 'https://b.example/') === 'https://a.example/x');
check('resolve relative', resolveHttpUrl('../img.png', 'https://example.com/news/story.html') === 'https://example.com/img.png');
check('resolve rejects javascript', resolveHttpUrl('javascript:alert(1)', 'https://example.com/') === null);
check('resolve rejects padded javascript', resolveHttpUrl(' \u0001 javascript:alert(1)', 'https://example.com/') === null);
check('resolve rejects data', resolveHttpUrl('data:text/html,x', 'https://example.com/') === null);
check('resolve rejects vbscript', resolveHttpUrl('vbscript:x', 'https://example.com/') === null);
check('resolve internal-origin repair', resolveHttpUrl('https://manul.localhost/pic.png', 'https://example.com/news/story.html') === 'https://example.com/pic.png');
check('resolve protocol-relative', resolveHttpUrl('//cdn.example.com/a.png', 'https://example.com/') === 'https://cdn.example.com/a.png');

// Hostile fixtures.
caseHas('script dropped with children',
  '<p>hi<script>alert(1)</script>there</p>', false,
  ['hi', 'there'], ['<script', 'alert']);

caseHas('style/class/id/on* stripped',
  '<p class="x" id="y" style="color:red" onclick="evil()">t</p>', false,
  ['<p>t</p>'], ['class=', 'id=', 'style=', 'onclick']);

caseHas('javascript link loses href',
  '<a href="javascript:alert(1)">click</a>', false,
  ['click'], ['javascript:', 'href=']);

caseHas('padded javascript link loses href',
  '<a href=" \u0001javascript:alert(1)">click</a>', false,
  ['click'], ['javascript:', 'href=']);

caseHas('data image blocked even when images allowed',
  '<img src="data:image/png;base64,AAAA" alt="cat">', true,
  ['Image blocked: cat'], ['data:image']);

caseHas('https image kept when allowed',
  '<img src="https://cdn.example.com/a.png" alt="A" onerror="x()">', true,
  ['src="https://cdn.example.com/a.png"', 'alt="A"'], ['onerror']);

caseHas('image placeholder when blocked',
  '<img src="https://cdn.example.com/a.png" alt="A">', false,
  ['Image blocked: A'], ['cdn.example.com', '<img']);

caseHas('relative image resolved against source',
  '<img src="../img/a.png">', true,
  ['src="https://example.com/img/a.png"'], []);

caseHas('relative link resolved, target dropped, rel forced',
  '<a href="/x?y=1" target="_blank" rel="opener">go</a>', false,
  ['href="https://example.com/x?y=1"', 'rel="noopener noreferrer"'],
  ['target=', 'rel="opener"']);

caseHas('svg subtree dropped',
  '<p>a</p><svg><script>x</script><a href="https://evil.example/">virus</a></svg><p>b</p>', false,
  ['a', 'b'], ['svg', 'virus', 'evil.example']);

caseHas('form and iframe dropped with children',
  '<form action="https://evil.example"><input value="v"><p>inside</p></form><iframe src="https://evil.example"></iframe><p>out</p>', false,
  ['out'], ['form', 'inside', 'iframe', 'evil.example']);

caseHas('nested tricks: unwrap harmless, drop script, strip handlers',
  '<div onclick="x()"><section><span onmouseover="y()">keep</span><script>bad()</script></section></div>', false,
  ['keep'], ['<section', '<script', 'onclick', 'onmouseover', 'bad()']);

caseHas('protocol-relative link keeps page scheme',
  '<a href="//other.example/p">o</a>', false,
  ['href="https://other.example/p"'], []);

caseHas('colspan/rowspan validated',
  '<table><tr><td colspan="2" style="x:1">c</td><td colspan="0">d</td><td colspan="9999">e</td></tr></table>', false,
  ['colspan="2"'], ['colspan="0"', '9999', 'style=']);

caseHas('template dropped',
  '<template><p>hidden</p></template><p>shown</p>', false,
  ['shown'], ['hidden', '<template']);

caseHas('math and object dropped',
  '<math><mi>x</mi></math><object data="https://evil.example/x"></object><p>ok</p>', false,
  ['ok'], ['<math', '<object', 'evil.example']);

caseHas('srcset stripped',
  '<img src="https://e.example/a.png" srcset="https://evil.example/b.png 2x">', true,
  ['src="https://e.example/a.png"'], ['srcset', 'evil.example']);

caseHas('titles kept on a and img',
  '<a href="https://example.com" title="T">x</a><img src="https://e.example/i.png" title="IT" alt="A">', true,
  ['title="T"', 'title="IT"'], []);

caseHas('comments removed',
  '<p>a</p><!-- secret --><p>b</p>', false,
  ['a', 'b'], ['secret', '<!--']);

caseHas('entity-encoded javascript href rejected',
  '<a href="&#106;avascript:alert(1)">click</a>', false,
  ['click'], ['href=']);

caseHas('unknown containers unwrap, text survives',
  '<main><article><header><h2>Head</h2></header><p>body</p></article></main>', false,
  ['Head', 'body'], ['<main', '<article', '<header']);

caseHas('picture dropped (its img/source with it)',
  '<picture><source srcset="https://evil.example/a.webp"><img src="https://e.example/a.png"></picture><p>after</p>', true,
  ['after'], ['evil.example', 'e.example/a.png']);

// Node/depth caps: a hostile page must not make the walk unbounded.
{
  const deep = '<div>'.repeat(150) + 'deep' + '</div>'.repeat(150) + '<p>shallow</p>';
  const { html, state } = sanitize(deep, false);
  check('deep nesting is capped without overflow', state.overflow === false);
  check('deep text dropped past the cap', !html.includes('deep'));
  check('shallow sibling survives', html.includes('shallow'));
}
{
  const many = '<p>x</p>'.repeat(READER_MAX_NODES + 5000);
  const { state } = sanitize(many, false);
  check('node cap trips overflow', state.overflow === true);
}

if (failures.length > 0) {
  console.error('FAILURES:\n' + failures.map((f) => ' - ' + f).join('\n'));
  process.exit(1);
}
console.log('reader sanitizer: ' + passed + ' checks passed');
