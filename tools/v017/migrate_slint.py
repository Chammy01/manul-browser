"""One-shot v0.1.7 migration: make crates/ui/ui/*.slint read the Theme global.

- Hex colors become Theme tokens (alpha variants use `.with-alpha(a)`).
- Context overrides fix colors whose meaning differs from their Manul value
  (selected-row ink, toolbar, chrome icons, etc.).
- Radii scale by Theme.round; popup/field radii use their own tokens.
- Inter / Cascadia Mono become Theme.font-ui / Theme.font-mono.
Run from the repo root on the v0.1.6 .slint files: python tools/v017/migrate_slint.py
"""
import glob
import re

DEFAULT = {
    'f7f7f7': 'ink-display', 'dddddd': 'ink-primary', 'aaaaaa': 'ink-secondary', '828286': 'ink-muted',
    '777777': 'ink-hint', '88868f': 'ink-icon', '7c7985': 'ink-icon-dim', '9e9ca6': 'chrome-icon',
    '6b6872': 'ink-faint', '46444c': 'ink-disabled', '58585b': 'ink-dim',
    '34c7b6': 'accent', '7cb7ff': 'accent-2', 'bda0ff': 'accent-private', '2d5b8a': 'selection',
    '8ab8e6': 'selection-ink', 'ff9494': 'danger', 'ffa2a8': 'danger-soft', 'e9c98a': 'warning',
    'c42b1c': 'close-hover', 'ffffff': 'hover-overlay', '000000': 'shadow',
    '0d0c0e': 'bg-window', '080709': 'bg-page', '050406': 'bg-chrome', '121013': 'bg-surface',
    '151318': 'bg-surface-focus', '17151a': 'bg-hover', '100e12': 'bg-panel', '141217': 'bg-panel-hover',
    '09080b': 'bg-sunken', '131119': 'popup-top', '0f0d15': 'popup-bottom', '1b1822': 'row-selected',
    '1a1824': 'row-highlight', '17151d': 'control', '1c1a23': 'control-hover', '1a1821': 'key-bg',
    '141319': 'shields-bg', '0b0a0c': 'tab-idle', '111014': 'tab-hover', '131117': 'pinned-bg',
    '29262c': 'toggle-off', '100f0c': 'strip-warn', '0f0d13': 'strip-info', '110c0e': 'strip-danger',
    '19171e': 'border-subtle', '24212b': 'border-mid', '302d34': 'border-strong', '262330': 'popup-border',
    '2a2735': 'key-border',
    # One-off greys folded into the nearest token (spec 2.7 parity note).
    '121017': 'bg-surface', '0d0b12': 'bg-sunken', '25222e': 'control-hover',
}

# Exact (file, substring) -> replacement, applied before the default mapping.
OVERRIDES = [
    # Popups share one vertical gradient.
    ('*', '@linear-gradient(180deg, #131119, #0f0d15)', 'Theme.popup-fill'),
    # Container identity colors are data, not theme.
    ('app-window', 'root.container-color == #2d5b8a', 'root.container-color == #2d5b8a'),
    ('app-window', 'border-color: #7cb7ff59;', 'border-color: #7cb7ff59;'),
    ('app-window', 'color: root.container-color == #2d5b8a ? #8ab8e6 : root.container-color;',
     'color: !Theme.dark ? Theme.ink-primary : root.container-color == #2d5b8a ? #8ab8e6 : root.container-color;'),
    ('tab-strip', 'root.accent == #34c7b6', 'root.accent == #34c7b6'),
    # Window, toolbar and strips.
    ('app-window', 'selection-foreground-color: root.private-window ? #080709 : #f7f7f7;',
     'selection-foreground-color: root.private-window ? Theme.bg-page : Theme.on-selection;'),
    ('app-window', 'color: root.shields-up ? #f7f7f7 : #7c7985;', 'color: root.shields-up ? Theme.shields-ink : Theme.ink-icon-dim;'),
    ('app-window', 'ink: root.shields-up ? root.protection-accent : #7c7985;',
     'ink: root.shields-up ? (Theme.shields-bg == Theme.bg-surface ? root.protection-accent : Theme.shields-ink) : Theme.ink-icon-dim;'),
    ('app-window', ': root.chrome-strip.kind == 4 ? #110c0e : #0d0c0e;', ': root.chrome-strip.kind == 4 ? Theme.strip-danger : Theme.bg-toolbar;'),
    ('app-window', 'color: #080709;', 'color: Theme.on-accent;'),
    ('app-window', 'background: #1b1822;\n        visible: root.tab-toast', 'background: Theme.row-selected;\n        visible: root.tab-toast'),
    # Tabs and caption buttons.
    ('tab-strip', 'background: root.dragging ? #1b1822 : root.item.active ? #0d0c0e : tab-pointer.has-hover ? #111014 : #0b0a0c;',
     'background: root.dragging ? Theme.control-hover : root.item.active ? Theme.tab-active : tab-pointer.has-hover ? Theme.tab-hover : Theme.tab-idle;'),
    ('tab-strip', 'ink: #88868f;\n                    clicked', 'ink: Theme.chrome-icon;\n                    clicked'),
    ('tab-strip', 'hover-background: #19171e;', 'hover-background: Theme.hover-overlay;'),
    ('tab-strip', 'background: #131117;\n    }\n    if root.private-window', 'background: Theme.border-subtle;\n    }\n    if root.private-window'),
    # Menu rows: the selected row carries its own ink (navy rows in Old-School).
    ('main-menu', 'ink: root.selected && root.glyph-ink == #828286 ? #aaaaaa : root.glyph-ink;',
     'ink: root.selected && root.glyph-ink == Theme.ink-muted ? Theme.on-row-selected : root.glyph-ink;'),
    ('main-menu', 'color: root.selected ? #f7f7f7 : #dddddd;', 'color: root.selected ? Theme.on-row-selected : Theme.ink-primary;'),
    ('main-menu', 'background: pointer.has-hover ? #1b1822 : transparent;', 'background: pointer.has-hover ? Theme.control-hover : transparent;'),
    ('main-menu', 'ink: root.selected == 7 ? #aaaaaa : #828286;', 'ink: root.selected == 7 ? Theme.on-row-selected : Theme.ink-muted;'),
    ('main-menu', 'color: root.selected == 7 ? #f7f7f7 : #dddddd;', 'color: root.selected == 7 ? Theme.on-row-selected : Theme.ink-primary;'),
    ('tab-menu', 'commands: row.glyph; ink: #828286;', 'commands: row.glyph; ink: root.selected == index ? Theme.on-row-selected : Theme.ink-muted;'),
    ('tab-menu', 'text: row.label; font-size: 13px; color: #dddddd;',
     'text: row.label; font-size: 13px; color: root.selected == index ? Theme.on-row-selected : Theme.ink-primary;'),
    ('new-tab-menu', 'ink: pointer.has-hover ? #dddddd : #88868f;', 'ink: pointer.has-hover ? Theme.on-row-selected : Theme.ink-icon;'),
    ('new-tab-menu', 'color: pointer.has-hover ? #f7f7f7 : #dddddd;', 'color: pointer.has-hover ? Theme.on-row-selected : Theme.ink-primary;'),
    # Hover fills that are not menu selection.
    ('downloads-popover', 'background: area.has-hover ? #1b1822 : transparent;', 'background: area.has-hover ? Theme.control-hover : transparent;'),
    ('downloads-popover', ': #1b1822;', ': Theme.control-hover;'),
    ('tab-hover-card', 'background: sleep.has-hover ? #1b1822 : transparent;', 'background: sleep.has-hover ? Theme.control-hover : transparent;'),
]



def color(match):
    h = match.group(1).lower()
    rgb, alpha = h[:6], h[6:]
    if rgb not in DEFAULT:
        raise ValueError(f'unmapped #{h}')
    tok = f'Theme.{DEFAULT[rgb]}'
    if rgb in ('ffffff', '000000'):
        # hover-overlay / shadow already carry their alpha.
        return tok
    if alpha:
        a = round(int(alpha, 16) / 255, 3)
        return f'{tok}.with-alpha({a})'
    return tok


def radius(match):
    prop, value = match.group(1), match.group(2).strip()
    m = re.fullmatch(r'(\d+)px', value)
    if not m or m.group(1) == '0':
        return match.group(0)
    n = int(m.group(1))
    if n == 14:
        return f'{prop}: Theme.r-popup;'
    if n == 12:
        return f'{prop}: max(0px, Theme.r-popup - 2px);'
    return f'{prop}: {n}px * Theme.round;'


for path in sorted(glob.glob('crates/ui/ui/*.slint')):
    name = path.replace('\\', '/').split('/')[-1][:-6]
    if name in ('theme', 'motion'):
        continue
    src = open(path, encoding='utf-8').read()
    s = src
    protected = {}
    for scope, old, new in OVERRIDES:
        if scope not in ('*', name) or old not in s:
            continue
        key = f'\0{len(protected)}\0'
        protected[key] = new
        s = s.replace(old, key)
    s = re.sub(r'#([0-9a-fA-F]{8}|[0-9a-fA-F]{6})\b', color, s)
    for key, new in protected.items():
        s = s.replace(key, new)
    s = re.sub(r'(border(?:-[a-z]+)*-radius): *([^;]+);', radius, s)
    s = s.replace('default-font-family: "Inter";', 'default-font-family: Theme.font-ui;')
    s = s.replace('font-family: "Cascadia Mono";', 'font-family: Theme.font-mono;')
    if 'Theme.' in s and 'from "theme.slint"' not in s:
        lines = s.split('\n')
        at = max((i for i, l in enumerate(lines) if l.startswith('import ')), default=-1) + 1
        lines.insert(at, 'import { Theme } from "theme.slint";')
        s = '\n'.join(lines)
    if s != src:
        open(path, 'w', encoding='utf-8', newline='\n').write(s)
    left = re.findall(r'#[0-9a-fA-F]{6,8}\b', s)
    print(f'{name}: literals left {left}')
