(() => {
    if (window !== window.top || !['http:', 'https:', 'file:'].includes(location.protocol)
        || location.hostname.replace(/\.$/, '') === 'manul.localhost') return;

    const post = window.chrome.webview.postMessage.bind(window.chrome.webview);
    let previous;
    let pending = false;
    function report() {
        pending = false;
        const inPip = Boolean(document.pictureInPictureElement);
        const hasVideo = inPip || Boolean(document.querySelector('video'));
        const message = 'manul|media|' + hasVideo + '|' + inPip;
        if (message !== previous) {
            previous = message;
            post(message);
        }
    }
    function schedule() {
        if (!pending) {
            pending = true;
            setTimeout(report, 0);
        }
    }
    function containsVideo(node) {
        return node.nodeType === 1 && (node.localName === 'video' || node.querySelector('video'));
    }
    new MutationObserver(records => {
        if (records.some(record =>
            Array.from(record.addedNodes).some(containsVideo) ||
            Array.from(record.removedNodes).some(containsVideo))) schedule();
    }).observe(document, { subtree: true, childList: true });
    for (const event of ['play', 'pause', 'enterpictureinpicture', 'leavepictureinpicture']) {
        document.addEventListener(event, (e) => {
            if (e.target instanceof HTMLVideoElement) {
                previous = undefined;
                schedule();
            }
        }, true);
    }
    window.addEventListener('pageshow', () => {
        previous = undefined;
        schedule();
    });
    schedule();
})();
