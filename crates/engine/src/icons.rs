use webview2_com::ExecuteScriptCompletedHandler;
use windows::core::{HSTRING, PWSTR};

use crate::{Result, TabView, engine_error, is_internal_url, take_pwstr};

// Read one URL from the current top document. Prefer larger declared square
// sizes, or an Apple touch icon without a sizes hint.
const DISCOVER: &str = r#"
    const links = document.querySelectorAll('link[rel~="apple-touch-icon"][href], link[rel~="icon"][sizes][href]');
    let best = '', score = 32;
    for (const link of links) {
        const apple = link.relList.contains('apple-touch-icon');
        const sizes = (link.getAttribute('sizes') || '').split(/\s+/);
        const size = sizes.reduce((best, token) => {
            const match = /^(\d+)x(\d+)$/i.exec(token);
            if (!match) return best;
            const side = Math.min(+match[1], +match[2]);
            return Math.max(best, +match[1] <= 256 && +match[2] <= 256 ? side : 0);
        }, apple && sizes[0] === '' ? 180 : 0);
        if (size > score && link.href.startsWith('https:') && link.href.length <= 4096) {
            best = link.href;
            score = size;
        }
    }
    return best;
"#;

impl TabView {
    /// Read the top document's declared large icon, if it still matches this navigation.
    pub fn discover_tile_icon(
        &self,
        page: &str,
        done: impl FnOnce(Option<String>) + 'static,
    ) -> Result<()> {
        if self.profile.private
            || is_internal_url(page)
            || !(page.starts_with("http://") || page.starts_with("https://"))
        {
            return Ok(());
        }
        let mut source = PWSTR::null();
        unsafe { self.core.Source(&mut source) }.map_err(engine_error)?;
        if take_pwstr(source) != page {
            return Ok(());
        }
        let page = serde_json::to_string(page).map_err(engine_error)?;
        let script = HSTRING::from(format!(
            "(() => {{ if (self !== top || location.href !== {page}) return ''; {DISCOVER} }})()"
        ));
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
            let url = (result.is_ok() && json.len() <= 32_768)
                .then(|| serde_json::from_str::<String>(&json).ok())
                .flatten()
                .filter(|url| !url.is_empty() && url.len() <= 4096);
            done(url);
            Ok(())
        }));
        unsafe { self.core.ExecuteScript(&script, &handler) }.map_err(engine_error)
    }
}
