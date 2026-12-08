nonce => {
    if (window !== top) return;
    window.__manulZapStop?.();
    const ident = /^[A-Za-z_-][A-Za-z0-9_-]*$/;
    const root = element => /^(html|body)$/i.test(element.localName);
    const selectorFor = element => {
        const steps = [];
        while (element && !root(element) && steps.length < 6) {
            const tag = element.localName;
            if (!ident.test(tag)) return '';
            if (ident.test(element.id)) steps.unshift(tag + '#' + element.id);
            else {
                let index = 1;
                for (let sibling = element.previousElementSibling; sibling; sibling = sibling.previousElementSibling) {
                    if (sibling.localName === tag) ++index;
                }
                steps.unshift(tag + ':nth-of-type(' + index + ')');
            }
            const selector = steps.join(' > ');
            if (selector.length > 256) return '';
            if (document.querySelectorAll(selector).length === 1) return selector;
            element = element.parentElement;
        }
        return '';
    };
    const overlay = document.createElement('div');
    overlay.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;outline:2px solid #BDA0FF;outline-offset:2px;background:#BDA0FF14;display:none';
    const chip = document.createElement('div');
    chip.style.cssText = 'position:absolute;bottom:100%;left:0;background:#BDA0FF;color:#14131A;padding:3px 6px;font:11.5px Cascadia Mono,monospace;white-space:nowrap';
    overlay.append(chip);
    document.documentElement.append(overlay);
    const move = event => {
        const element = event.target;
        if (!(element instanceof Element)) return;
        const selector = selectorFor(element);
        const rect = element.getBoundingClientRect();
        chip.textContent = root(element) ? 'That would hide the whole page' : selector;
        Object.assign(overlay.style, {
            display: chip.textContent ? 'block' : 'none',
            left: rect.left + 'px', top: rect.top + 'px',
            width: rect.width + 'px', height: rect.height + 'px'
        });
        chip.style.bottom = rect.top < 24 ? 'auto' : '100%';
    };
    const pick = event => {
        event.preventDefault();
        event.stopImmediatePropagation();
        if (!(event.target instanceof Element)) return;
        const selector = selectorFor(event.target);
        if (!selector) return;
        stop();
        window.chrome.webview.postMessage('manul-zap:' + nonce + ':' + selector);
    };
    const stop = () => {
        clearTimeout(timer);
        window.removeEventListener('pointermove', move, true);
        window.removeEventListener('click', pick, true);
        overlay.remove();
        delete window.__manulZapStop;
    };
    const timer = setTimeout(stop, 120000);
    window.__manulZapStop = stop;
    window.addEventListener('pointermove', move, true);
    window.addEventListener('click', pick, true);
}
