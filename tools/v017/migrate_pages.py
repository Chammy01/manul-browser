"""One-shot v0.1.7 migration: make crates/engine/pages/*.css read theme tokens.

- Drops page-level definitions of tokens that theme.css now owns.
- Rewrites hex / rgb(a) colors to var(--token) or color-mix(... var(--token) N%, transparent).
- Scales px border radii by var(--round); swaps the Inter / Cascadia font stacks for theme vars.
Run from the repo root: python tools/v017/migrate_pages.py
"""
import glob
import re

OWNED = {
    'bg-page', 'bg-window', 'bg-chrome', 'bg-surface', 'bg-surface-hover', 'bg-panel', 'bg-code',
    'bg-inactive-tab', 'popup-top', 'popup-bottom', 'popup-border', 'menu-row-selected', 'border-subtle',
    'border-mid', 'border-strong', 'ink-display', 'ink-primary', 'ink-secondary', 'ink-muted', 'ink-dim',
    'brand-teal', 'brand-blue', 'brand-lavender', 'brand-primary', 'danger', 'warning', 'mem-other',
    'radius-popover', 'radius-card', 'radius-control', 'radius-tab', 'radius-window', 'mono',
}

TOKENS = {
    'bg-page': 0x080709, 'bg-window': 0x0d0c0e, 'bg-chrome': 0x050406, 'bg-surface': 0x121013,
    'bg-surface-hover': 0x17151a, 'bg-panel': 0x100e12, 'bg-panel-hover': 0x141217, 'bg-code': 0x09080b,
    'bg-inactive-tab': 0x0b0a0c, 'popup-top': 0x131119, 'popup-bottom': 0x0f0d15, 'popup-border': 0x262330,
    'menu-row-selected': 0x1b1822, 'border-subtle': 0x19171e, 'border-mid': 0x24212b, 'border-strong': 0x302d34,
    'ink-display': 0xf7f7f7, 'ink-primary': 0xdddddd, 'ink-secondary': 0xaaaaaa, 'ink-muted': 0x828286,
    'ink-dim': 0x58585b, 'brand-teal': 0x34c7b6, 'brand-blue': 0x7cb7ff, 'brand-lavender': 0xbda0ff,
    'brand-primary': 0x2d5b8a, 'danger': 0xff9494, 'warning': 0xe9c98a, 'mem-other': 0x5b5864,
    'scrollbar-track': 0x0a090b, 'scrollbar-thumb': 0x23202a, 'scrollbar-thumb-hover': 0x332f3d,
}
# Colors that are not tokens but mean one.
ALIAS = {
    0xffffff: 'ink-display', 0xd4d2d6: 'ink-primary', 0x85818a: 'ink-muted', 0xffb4b4: 'danger',
    0xff7b72: 'danger', 0xf26d6d: 'danger', 0xc42b1c: 'danger', 0x000000: 'shadow-base',
    0x121014: 'bg-surface',
}
NEUTRALS = [k for k in TOKENS if k.startswith(('bg-', 'border-', 'popup-', 'menu-', 'scrollbar-'))]


def nearest(rgb):
    if rgb in ALIAS:
        return ALIAS[rgb]
    for k, v in TOKENS.items():
        if v == rgb:
            return k
    r, g, b = rgb >> 16, (rgb >> 8) & 255, rgb & 255
    if max(r, g, b) - min(r, g, b) > 40:
        raise ValueError(f'unmapped colored value #{rgb:06x}')
    def dist(k):
        v = TOKENS[k]
        return (r - (v >> 16)) ** 2 + (g - ((v >> 8) & 255)) ** 2 + (b - (v & 255)) ** 2
    return min(NEUTRALS, key=dist)


def expr(rgb, alpha):
    tok = nearest(rgb)
    if alpha >= 0.999:
        return f'var(--{tok})'
    pct = round(alpha * 100, 1)
    pct = int(pct) if pct == int(pct) else pct
    return f'color-mix(in srgb, var(--{tok}) {pct}%, transparent)'


def hexrepl(m):
    h = m.group(1)
    if len(h) in (3, 4):
        h = ''.join(c * 2 for c in h)
    rgb = int(h[:6], 16)
    alpha = int(h[6:8], 16) / 255 if len(h) == 8 else 1.0
    return expr(rgb, alpha)


def rgbarepl(m):
    inner = m.group(1).strip()
    if '/' in inner:
        nums, a = inner.split('/')
        parts = nums.split()
        a = a.strip()
        alpha = float(a[:-1]) / 100 if a.endswith('%') else float(a)
    else:
        parts = [p.strip() for p in inner.split(',')]
        alpha = float(parts[3]) if len(parts) == 4 else 1.0
        parts = parts[:3]
    r, g, b = (int(p) for p in parts)
    if alpha == 0:
        return 'transparent'
    return expr((r << 16) | (g << 8) | b, alpha)


def radius(m):
    def scale(n):
        v = n.group(0)
        return f'calc({v} * var(--round))'
    return m.group(1) + re.sub(r'(?<![\w.-])\d+(\.\d+)?px', scale, m.group(2)) + m.group(3)


for path in sorted(glob.glob('crates/engine/pages/*.css')):
    src = open(path, encoding='utf-8-sig').read()
    out = []
    for line in src.splitlines(keepends=True):
        m = re.match(r'\s*--([a-z0-9-]+)\s*:', line)
        if m and m.group(1) in OWNED and ';' in line and line.count(':') == 1:
            continue
        out.append(line)
    s = ''.join(out)
    # :root lines holding several declarations (one-line blocks)
    def strip_owned(block):
        body = block.group(2)
        decls = [d for d in body.split(';')]
        keep = [d for d in decls if not (re.match(r'\s*--([a-z0-9-]+)\s*:', d) and re.match(r'\s*--([a-z0-9-]+)', d).group(1) in OWNED)]
        return block.group(1) + ';'.join(keep) + block.group(3)
    s = re.sub(r'(:root\s*\{)([^}]*)(\})', strip_owned, s)
    s = re.sub(r',\s*#[0-9a-fA-F]{3,8}\)', ')', s)  # drop hex fallbacks in var(--x, #hex)
    hexval = r'#([0-9a-fA-F]{8}|[0-9a-fA-F]{6}|[0-9a-fA-F]{3,4})\b'
    s = re.sub(r'(:[^;{}]*)', lambda d: re.sub(hexval, hexrepl, d.group(1)), s)
    s = re.sub(r'(?<!s)rgba?\(([^)]*)\)', rgbarepl, s)
    s = re.sub(r"'Cascadia Code',\s*'Cascadia Mono',\s*Consolas,\s*monospace", 'var(--mono)', s)
    s = re.sub(r'(border(?:-[a-z]+)*-radius\s*:)([^;}]*)([;}])', radius, s)
    s = re.sub(r'Inter,\s*"Segoe UI",\s*sans-serif', 'var(--font-ui)', s)
    s = re.sub(r'"Cascadia Code",\s*"Cascadia Mono",\s*Consolas,\s*monospace', 'var(--mono)', s)
    s = re.sub(r':root\s*\{\s*\}\n?', '', s)
    open(path, 'w', encoding='utf-8', newline='\n').write(s)
    left = re.findall(r'#[0-9a-fA-F]{3,8}\b|rgba?\(', s)
    print(f'{path}: leftover color literals {len(left)}')
